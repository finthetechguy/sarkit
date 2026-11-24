//! The STRG block: item names and the name lookup tree.

use alloc::vec::Vec;

use crate::common::{ItemId, Reference, SizedReference, item_type, type_id};
use crate::error::{Context, Error, ErrorKind, Result};
use crate::reader::Reader;
use crate::writer::Writer;

/// One name in the string table.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct StringEntry {
    /// Type and location of the name, relative to the string table.
    pub reference: SizedReference,
    /// The stored bytes, including the trailing NUL.
    pub data: Vec<u8>,
}

impl StringEntry {
    /// The name without the trailing NUL.
    pub fn name(&self) -> &[u8] {
        self.data.strip_suffix(&[0]).unwrap_or(&self.data)
    }
}

/// One node of the lookup tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TreeNode {
    /// Non-zero for a leaf.
    pub leaf: u16,
    /// Bit tested by a branch: byte `bit >> 3`, most significant bit first.
    pub bit: u16,
    /// Node taken when the bit is clear.
    pub left: u32,
    /// Node taken when the bit is set.
    pub right: u32,
    /// Index into the string table, or `u32::MAX`.
    pub string_index: u32,
    /// Item the name belongs to.
    pub item_id: ItemId,
}

impl TreeNode {
    /// Size in bytes.
    pub const SIZE: usize = 20;

    /// True for a leaf.
    pub fn is_leaf(&self) -> bool {
        self.leaf != 0
    }

    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(TreeNode {
            leaf: r.u16()?,
            bit: r.u16()?,
            left: r.u32()?,
            right: r.u32()?,
            string_index: r.u32()?,
            item_id: ItemId::read(r)?,
        })
    }

    fn write(&self, w: &mut Writer) {
        w.u16(self.leaf);
        w.u16(self.bit);
        w.u32(self.left);
        w.u32(self.right);
        w.u32(self.string_index);
        self.item_id.write(w);
    }
}

/// The name lookup tree (a Patricia tree over the name bits).
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Tree {
    /// Index of the root node.
    pub root: u32,
    /// All nodes, in file order.
    pub nodes: Vec<TreeNode>,
}

impl Tree {
    /// Builds the tree for names in string index order, inserting them in retail order (by item type, then index).
    pub fn build(names: &[(&[u8], ItemId)]) -> Result<Self> {
        let mut order: Vec<usize> = (0..names.len()).collect();
        order.sort_by_key(|&i| (insert_rank(names[i].1.kind()), names[i].1.index()));

        let mut tree = Tree {
            root: NONE,
            nodes: Vec::with_capacity(names.len() * 2),
        };
        for i in order {
            let (name, item_id) = names[i];
            let leaf = TreeNode {
                leaf: 1,
                bit: 0xffff,
                left: NONE,
                right: NONE,
                string_index: i as u32,
                item_id,
            };
            let Some(found) = tree.walk(name) else {
                tree.root = tree.nodes.len() as u32;
                tree.nodes.push(leaf);
                continue;
            };
            let other = names[found.string_index as usize].0;
            let bit = first_diff_bit(name, other)
                .ok_or_else(|| Error::new(ErrorKind::Invalid("duplicate name"), 0))?;
            let bit = u16::try_from(bit)
                .ok()
                .filter(|&b| b != 0xffff)
                .ok_or_else(|| Error::new(ErrorKind::Invalid("name too long"), 0))?;

            let leaf_index = tree.nodes.len() as u32;
            tree.nodes.push(leaf);
            let branch_index = tree.nodes.len() as u32;

            let mut parent: Option<(usize, bool)> = None;
            let mut next = tree.root;
            loop {
                let node = &tree.nodes[next as usize];
                if node.is_leaf() || node.bit >= bit {
                    break;
                }
                let set = test_bit(name, node.bit);
                parent = Some((next as usize, set));
                next = if set { node.right } else { node.left };
            }
            let (left, right) = if test_bit(name, bit) {
                (next, leaf_index)
            } else {
                (leaf_index, next)
            };
            tree.nodes.push(TreeNode {
                leaf: 0,
                bit,
                left,
                right,
                string_index: NONE,
                item_id: ItemId::NONE,
            });
            match parent {
                None => tree.root = branch_index,
                Some((p, true)) => tree.nodes[p].right = branch_index,
                Some((p, false)) => tree.nodes[p].left = branch_index,
            }
        }
        if tree.nodes.is_empty() {
            tree.root = 0;
        }
        Ok(tree)
    }

    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let root = r.u32().context("root")?;
        let count = r.u32().context("count")? as usize;
        let count = r.check_count(count, TreeNode::SIZE).context("count")?;
        let mut nodes = Vec::with_capacity(count);
        for i in 0..count {
            nodes.push(TreeNode::read(r).context(("node", i))?);
        }
        Ok(Tree { root, nodes })
    }

    fn write(&self, w: &mut Writer) {
        w.u32(self.root);
        w.u32(self.nodes.len() as u32);
        for n in &self.nodes {
            n.write(w);
        }
    }

    /// Walks the tree for `name` and returns the leaf it ends on.
    pub fn walk(&self, name: &[u8]) -> Option<&TreeNode> {
        let mut node = self.nodes.get(self.root as usize)?;
        // A valid walk visits each node at most once, so this bounds hostile trees.
        for _ in 0..self.nodes.len() {
            if node.is_leaf() {
                return Some(node);
            }
            let next = if test_bit(name, node.bit) {
                node.right
            } else {
                node.left
            };
            node = self.nodes.get(next as usize)?;
        }
        None
    }
}

/// The STRG block of a sound archive.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Strg {
    /// Reference to the string table, relative to the block body.
    pub table_ref: Reference,
    /// Reference to the lookup tree, relative to the block body.
    pub tree_ref: Reference,
    /// Names, in item order.
    pub strings: Vec<StringEntry>,
    /// The lookup tree.
    pub tree: Tree,
    /// Bytes between the last name and the tree, kept as read.
    pub tree_padding: Vec<u8>,
    /// Bytes after the tree up to the block size, kept as read.
    pub tail_padding: Vec<u8>,
}

/// Size of the block magic and size fields.
const BLOCK_HEADER: usize = 8;

impl Strg {
    /// Reads the block from a reader over exactly the block bytes.
    pub fn read(block: &Reader<'_>) -> Result<Self> {
        Self::read_inner(block).context("STRG")
    }

    fn read_inner(block: &Reader<'_>) -> Result<Self> {
        let mut r = block.at(0)?;
        r.expect_magic(*b"STRG")?;
        let size = r.u32().context("size")? as usize;
        if size != block.len() {
            return Err(r.error_at(4, ErrorKind::Invalid("block size does not match")));
        }
        let table_ref = Reference::read(&mut r).context("table_ref")?;
        let tree_ref = Reference::read(&mut r).context("tree_ref")?;
        let body = block.sub(BLOCK_HEADER, size - BLOCK_HEADER)?;

        let table_pos = table_ref
            .target(0)
            .ok_or_else(|| r.error_at(8, ErrorKind::Invalid("null string table")))?;
        let table_len = body.len().checked_sub(table_pos).ok_or_else(|| {
            r.error_at(
                12,
                ErrorKind::OutOfBounds {
                    start: table_pos,
                    len: 0,
                },
            )
        })?;
        let table = body.sub(table_pos, table_len).context("table")?;
        let strings = read_strings(table).context("table")?;

        let tree_pos = tree_ref
            .target(0)
            .ok_or_else(|| r.error_at(16, ErrorKind::Invalid("null lookup tree")))?;
        let mut tr = body.at(tree_pos).context("tree")?;
        let tree = Tree::read(&mut tr).context("tree")?;

        let strings_end = strings.last().map_or(table_pos + 4, |s| {
            table_pos + s.reference.reference.offset as usize + s.data.len()
        });
        let tree_padding = match tree_pos.checked_sub(strings_end) {
            Some(n) => body.slice(strings_end, n)?.to_vec(),
            None => Vec::new(),
        };
        let tail_padding = body.slice(tr.pos(), tr.remaining())?.to_vec();
        let strg = Strg {
            table_ref,
            tree_ref,
            strings,
            tree,
            tree_padding,
            tail_padding,
        };
        let mut w = Writer::new(block.endian());
        let same = strg.write(&mut w).is_ok() && w.as_slice() == block.slice(0, block.len())?;
        if !same {
            return Err(
                block.error_at(0, ErrorKind::Invalid("block is not in the standard layout"))
            );
        }
        Ok(strg)
    }

    /// Writes the block, placing each part at its stored offset.
    pub fn write(&self, w: &mut Writer) -> Result<()> {
        let start = w.pos();
        w.bytes(b"STRG");
        let size = w.reserve_u32();
        self.table_ref.write(w);
        self.tree_ref.write(w);
        let body = start + BLOCK_HEADER;

        let table = body + self.table_ref.offset as usize;
        w.pad_to(table, 0)?;
        w.u32(self.strings.len() as u32);
        for s in &self.strings {
            s.reference.write(w);
        }
        for s in &self.strings {
            w.pad_to(table + s.reference.reference.offset as usize, 0)?;
            w.bytes(&s.data);
        }
        w.bytes(&self.tree_padding);
        w.pad_to(body + self.tree_ref.offset as usize, 0)?;
        self.tree.write(w);
        w.bytes(&self.tail_padding);
        w.patch_offset(size, start)
    }

    /// Builds a block with the standard layout from names in string index order.
    pub fn new(names: &[(&[u8], ItemId)]) -> Result<Self> {
        let tree = Tree::build(names)?;
        let table_pos = 0x10;
        let mut offset = 4 + names.len() * SizedReference::SIZE;
        let mut strings = Vec::with_capacity(names.len());
        for (name, _) in names {
            let mut data = Vec::with_capacity(name.len() + 1);
            data.extend_from_slice(name);
            data.push(0);
            let reference =
                SizedReference::new(type_id::STRING, to_u32(offset)?, to_u32(data.len())?);
            offset += data.len();
            strings.push(StringEntry { reference, data });
        }
        let strings_end = table_pos + offset;
        let tree_pos = strings_end.next_multiple_of(4);
        let tree_end = tree_pos + 8 + tree.nodes.len() * TreeNode::SIZE;
        let block_end = (BLOCK_HEADER + tree_end).next_multiple_of(0x20);
        Ok(Strg {
            table_ref: Reference::new(type_id::STRING_TABLE, to_u32(table_pos)?),
            tree_ref: Reference::new(type_id::PATRICIA_TREE, to_u32(tree_pos)?),
            strings,
            tree,
            tree_padding: alloc::vec![0; tree_pos - strings_end],
            tail_padding: alloc::vec![0; block_end - BLOCK_HEADER - tree_end],
        })
    }

    /// Number of names.
    pub fn len(&self) -> usize {
        self.strings.len()
    }

    /// True if there are no names.
    pub fn is_empty(&self) -> bool {
        self.strings.is_empty()
    }

    /// The name at a string index, without the trailing NUL.
    pub fn name(&self, index: usize) -> Option<&[u8]> {
        self.strings.get(index).map(StringEntry::name)
    }

    /// Finds the item for a name by searching the lookup tree.
    pub fn find(&self, name: &[u8]) -> Option<ItemId> {
        let leaf = self.tree.walk(name)?;
        (self.name(leaf.string_index as usize)? == name).then_some(leaf.item_id)
    }
}

const NONE: u32 = u32::MAX;

fn to_u32(v: usize) -> Result<u32> {
    u32::try_from(v).map_err(|_| Error::new(ErrorKind::Invalid("block too large"), 0))
}

fn insert_rank(kind: u8) -> u8 {
    match kind {
        item_type::SOUND => 0,
        item_type::SOUND_GROUP => 1,
        item_type::BANK => 2,
        item_type::PLAYER => 3,
        item_type::GROUP => 4,
        item_type::WAVE_ARCHIVE => 5,
        _ => 6,
    }
}

fn test_bit(name: &[u8], bit: u16) -> bool {
    name.get(usize::from(bit >> 3))
        .is_some_and(|b| b & (0x80 >> (bit & 7)) != 0)
}

/// First bit where two names differ, counting bytes past the end as zero.
fn first_diff_bit(a: &[u8], b: &[u8]) -> Option<usize> {
    let len = a.len().max(b.len());
    (0..len).find_map(|i| {
        let x = a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0);
        (x != 0).then(|| i * 8 + x.leading_zeros() as usize)
    })
}

fn read_strings(table: Reader<'_>) -> Result<Vec<StringEntry>> {
    let mut r = table.clone();
    let count = r.u32().context("count")? as usize;
    let count = r
        .check_count(count, SizedReference::SIZE)
        .context("count")?;
    let mut strings = Vec::with_capacity(count);
    for i in 0..count {
        let reference = SizedReference::read(&mut r).context(("string", i))?;
        if reference.reference.type_id != type_id::STRING {
            return Err(r.error(ErrorKind::Invalid("unexpected string type")))
                .context(("string", i));
        }
        let data = table
            .slice(reference.reference.offset as usize, reference.size as usize)
            .context(("string", i))?
            .to_vec();
        strings.push(StringEntry { reference, data });
    }
    Ok(strings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reader::Endian;
    use alloc::vec;

    // Tree over "A" (0x41) and "C" (0x43), which first differ at bit 6 of byte 0.
    fn sample() -> Strg {
        let leaf = |s, id| TreeNode {
            leaf: 1,
            bit: 0xffff,
            left: u32::MAX,
            right: u32::MAX,
            string_index: s,
            item_id: ItemId(id),
        };
        let strings = vec![
            StringEntry {
                reference: SizedReference::new(type_id::STRING, 0x1c, 2),
                data: b"A\0".to_vec(),
            },
            StringEntry {
                reference: SizedReference::new(type_id::STRING, 0x1e, 2),
                data: b"C\0".to_vec(),
            },
        ];
        Strg {
            table_ref: Reference::new(type_id::STRING_TABLE, 0x10),
            tree_ref: Reference::new(type_id::PATRICIA_TREE, 0x34),
            strings,
            tree: Tree {
                root: 2,
                nodes: vec![
                    leaf(0, 0x0100_0000),
                    leaf(1, 0x0300_0001),
                    TreeNode {
                        leaf: 0,
                        bit: 6,
                        left: 0,
                        right: 1,
                        string_index: u32::MAX,
                        item_id: ItemId::NONE,
                    },
                ],
            },
            tree_padding: vec![0; 4],
            tail_padding: vec![0; 0x4],
        }
    }

    #[test]
    fn write_read_and_search() {
        let strg = sample();
        let mut w = Writer::new(Endian::Little);
        strg.write(&mut w).unwrap();
        let bytes = w.into_inner();
        assert_eq!(bytes.len(), 8 + 0x34 + 8 + 3 * TreeNode::SIZE + 4);
        let back = Strg::read(&Reader::new(&bytes, Endian::Little)).unwrap();
        assert_eq!(back, strg);
        assert_eq!(back.find(b"A"), Some(ItemId(0x0100_0000)));
        assert_eq!(back.find(b"C"), Some(ItemId(0x0300_0001)));
        assert_eq!(back.find(b"B"), None);
        assert_eq!(back.find(b""), None);
        assert_eq!(back.name(1), Some(&b"C"[..]));
    }

    #[test]
    fn hostile_trees_end() {
        let mut strg = sample();
        strg.tree.nodes[2].left = 2;
        strg.tree.nodes[2].right = 2;
        assert_eq!(strg.find(b"A"), None);
        strg.tree.root = 99;
        assert_eq!(strg.find(b"A"), None);
        strg.tree.nodes.clear();
        assert_eq!(strg.find(b"A"), None);
    }

    #[test]
    fn overlapping_strings_fail() {
        let strg = sample();
        let mut w = Writer::new(Endian::Little);
        strg.write(&mut w).unwrap();
        let good = w.into_inner();
        assert!(Strg::read(&Reader::new(&good, Endian::Little)).is_ok());
        // The second entry's offset: block header, table count, one entry, then the reference type.
        let at = 8 + strg.table_ref.offset as usize + 4 + 12 + 4;
        let mut bad = good.clone();
        bad[at] -= 1;
        assert!(Strg::read(&Reader::new(&bad, Endian::Little)).is_err());
    }

    #[test]
    fn truncated_blocks_fail() {
        let mut w = Writer::new(Endian::Little);
        sample().write(&mut w).unwrap();
        let bytes = w.into_inner();
        for len in 0..bytes.len() {
            let mut cut = bytes[..len].to_vec();
            if len >= 8 {
                cut[4..8].copy_from_slice(&(len as u32).to_le_bytes());
            }
            let _ = Strg::read(&Reader::new(&cut, Endian::Little));
        }
        let mut bad = bytes.clone();
        bad[4] ^= 1;
        assert!(Strg::read(&Reader::new(&bad, Endian::Little)).is_err());
    }

    #[test]
    fn build_matches_hand_made_tree() {
        let names: [(&[u8], ItemId); 2] =
            [(b"A", ItemId(0x0100_0000)), (b"C", ItemId(0x0300_0001))];
        assert_eq!(Tree::build(&names).unwrap(), sample().tree);
    }

    #[test]
    fn build_orders_by_item_type() {
        let names: [(&[u8], ItemId); 4] = [
            (b"WARC", ItemId::new(item_type::WAVE_ARCHIVE, 0)),
            (b"GROUP", ItemId::new(item_type::GROUP, 0)),
            (b"PLAYER", ItemId::new(item_type::PLAYER, 0)),
            (b"SE", ItemId::new(item_type::SOUND, 0)),
        ];
        let strg = Strg::new(&names).unwrap();
        let leaves: Vec<u32> = strg
            .tree
            .nodes
            .iter()
            .filter(|n| n.is_leaf())
            .map(|n| n.string_index)
            .collect();
        assert_eq!(leaves, [3, 2, 1, 0]);
        for (name, id) in names {
            assert_eq!(strg.find(name), Some(id));
        }
        let mut w = Writer::new(Endian::Little);
        strg.write(&mut w).unwrap();
        assert_eq!(w.pos() % 0x20, 0);
        assert_eq!(
            Strg::read(&Reader::new(w.as_slice(), Endian::Little)).unwrap(),
            strg
        );
    }

    #[test]
    fn build_prefixes_and_errors() {
        let names: [(&[u8], ItemId); 3] =
            [(b"AB", ItemId(1)), (b"A", ItemId(2)), (b"ABC", ItemId(3))];
        let tree = Strg::new(&names).unwrap();
        for (name, id) in names {
            assert_eq!(tree.find(name), Some(id));
        }
        assert!(Tree::build(&[(b"A", ItemId(1)), (b"A", ItemId(2))]).is_err());
        assert!(Tree::build(&[(b"A", ItemId(1)), (b"A\0", ItemId(2))]).is_err());
        let empty = Strg::new(&[]).unwrap();
        assert!(empty.is_empty());
        assert_eq!(empty.find(b""), None);
    }
}
