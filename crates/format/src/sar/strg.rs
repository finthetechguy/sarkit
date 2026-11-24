//! The STRG block: item names and the name lookup tree.

use alloc::vec::Vec;

use crate::common::{ItemId, Reference, SizedReference, type_id};
use crate::error::{Context, ErrorKind, Result};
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
            let byte = usize::from(node.bit >> 3);
            let mask = 0x80 >> (node.bit & 7);
            let set = name.get(byte).is_some_and(|b| b & mask != 0);
            let next = if set { node.right } else { node.left };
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
        Ok(Strg {
            table_ref,
            tree_ref,
            strings,
            tree,
            tree_padding,
            tail_padding,
        })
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
                root: 0,
                nodes: vec![
                    TreeNode {
                        leaf: 0,
                        bit: 6,
                        left: 1,
                        right: 2,
                        string_index: u32::MAX,
                        item_id: ItemId::NONE,
                    },
                    leaf(0, 0x0100_0000),
                    leaf(1, 0x0300_0001),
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
        strg.tree.nodes[0].left = 0;
        strg.tree.nodes[0].right = 0;
        assert_eq!(strg.find(b"A"), None);
        strg.tree.root = 99;
        assert_eq!(strg.find(b"A"), None);
        strg.tree.nodes.clear();
        assert_eq!(strg.find(b"A"), None);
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
}
