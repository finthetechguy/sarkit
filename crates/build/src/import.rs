//! SoundMaker projects (`.cspj` with its `.csst` sound sets) to project manifests.
//!
//! Every enabled item becomes a manifest entry with the same name and settings, and its source
//! files keep their paths, so the MIDI, MML, XML banks and AIFF files are used as they are.

use std::path::{Component, Path, PathBuf};

use sarkit_convert::xml::{self, Node};

use crate::compile::{BuildError, err};
use crate::manifest::{
    ArchiveSettings, Bank, BiquadType, DecayCurve, Encoding, Filters, Group, GroupItem,
    GroupOutput, Limits, PanCurve, PanMode, Platform, Player, Project, Sends, SequenceSet,
    SequenceSound, Sound3d, StreamSound, StreamTrack, WaveArchive, WaveSound, WaveSoundSet,
};

/// The archive and stream file version that SoundMaker 2.0 writes.
const VERSION: &str = "2.0.0";

/// A project read from SoundMaker files.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Imported {
    /// The manifest.
    pub project: Project,
    /// Settings that the manifest cannot hold, which the build leaves out.
    pub warnings: Vec<String>,
}

/// The absolute form of `path`, with `.` and `..` parts worked out.
fn absolute(path: &Path) -> Result<PathBuf, BuildError> {
    let full = std::path::absolute(path).map_err(|e| err(format!("{}: {e}", path.display())))?;
    let mut out = PathBuf::new();
    for c in full.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    Ok(out)
}

fn read(path: &Path) -> Result<Node, BuildError> {
    let text =
        std::fs::read_to_string(path).map_err(|e| err(format!("{}: {e}", path.display())))?;
    xml::parse(text.trim_start_matches('\u{feff}'))
        .map_err(|e| err(format!("{}: {e}", path.display())))
}

/// `path`, written from the folder `from`; both count from the same folder.
fn relative(path: &Path, from: &Path) -> PathBuf {
    fn parts(p: &Path) -> Vec<Component<'_>> {
        p.components()
            .filter(|c| !matches!(c, Component::CurDir))
            .collect()
    }
    let (a, b) = (parts(path), parts(from));
    let same = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let mut out = PathBuf::new();
    for _ in same..b.len() {
        out.push("..");
    }
    out.extend(&a[same..]);
    out
}

/// Reads parameters of one item, naming the item in errors.
struct Item<'a> {
    node: &'a Node,
    kind: &'static str,
    name: String,
}

impl<'a> Item<'a> {
    fn new(node: &'a Node, kind: &'static str) -> Result<Self, BuildError> {
        let name = node
            .attribute("Name")
            .filter(|n| !n.is_empty())
            .ok_or_else(|| err(format!("a {kind} has no name")))?;
        Ok(Item {
            node,
            kind,
            name: name.to_string(),
        })
    }

    fn fail(&self, message: String) -> BuildError {
        err(format!("{} `{}`: {message}", self.kind, self.name))
    }

    fn text(&self, name: &str) -> Option<&'a str> {
        self.node.param(name)
    }

    fn number<T: std::str::FromStr>(&self, name: &str, default: T) -> Result<T, BuildError> {
        number(self.node, name, default).map_err(|m| self.fail(m))
    }

    fn flag(&self, name: &str, default: bool) -> Result<bool, BuildError> {
        flag(self.node, name, default).map_err(|m| self.fail(m))
    }

    /// The target of a reference parameter such as `PlayerReference`.
    fn target(&self, name: &str) -> Option<&'a str> {
        self.node
            .child("Parameters")?
            .child(name)?
            .attribute("Target")
            .filter(|t| !t.is_empty())
    }

    fn path(&self, base: &Path) -> Result<PathBuf, BuildError> {
        let p = self
            .text("FilePath")
            .filter(|p| !p.is_empty())
            .ok_or_else(|| self.fail("no `FilePath`".into()))?;
        Ok(base.join(p.replace('\\', "/")))
    }

    fn choice<T: Copy>(
        &self,
        name: &str,
        default: T,
        values: &[(&str, T)],
    ) -> Result<T, BuildError> {
        match self.text(name) {
            None => Ok(default),
            Some(t) => values
                .iter()
                .find(|(k, _)| *k == t)
                .map(|(_, v)| *v)
                .ok_or_else(|| self.fail(format!("unknown `{name}` `{t}`"))),
        }
    }
}

fn number<T: std::str::FromStr>(node: &Node, name: &str, default: T) -> Result<T, String> {
    match node.param(name) {
        None => Ok(default),
        Some(t) => t
            .parse()
            .map_err(|_| format!("`{name}` is `{t}`, which is not a number in range")),
    }
}

fn flag(node: &Node, name: &str, default: bool) -> Result<bool, String> {
    match node.param(name) {
        None => Ok(default),
        Some("True") => Ok(true),
        Some("False") => Ok(false),
        Some(t) => Err(format!("`{name}` is `{t}`, which is not `True` or `False`")),
    }
}

fn sends(node: &Node) -> Result<Sends, String> {
    let mut out = Sends::default();
    let Some(list) = node.path(&["Parameters", "Sends"]) else {
        return Ok(out);
    };
    for s in list.all("Send") {
        let t = s.text.trim();
        let v: u8 = t
            .parse()
            .map_err(|_| format!("send `{t}` is not 0 to 127"))?;
        match s.attribute("Name") {
            Some("MainSend") => out.main = v,
            Some("AuxASend") => out.aux_a = v,
            Some("AuxBSend") => out.aux_b = v,
            other => return Err(format!("unknown send `{}`", other.unwrap_or_default())),
        }
    }
    Ok(out)
}

fn filters(item: &Item<'_>) -> Result<Filters, BuildError> {
    Ok(Filters {
        lpf: item.number("LPF", 64)?,
        biquad_type: item.choice(
            "BiquadType",
            BiquadType::None,
            &[
                ("None", BiquadType::None),
                ("LPF", BiquadType::Lpf),
                ("HPF", BiquadType::Hpf),
                ("BPF512", BiquadType::Bpf512),
                ("BPF1024", BiquadType::Bpf1024),
                ("BPF2048", BiquadType::Bpf2048),
            ],
        )?,
        biquad: item.number("Biquad", 0)?,
    })
}

fn encoding(item: &Item<'_>) -> Result<Encoding, BuildError> {
    item.choice(
        "WaveEncoding",
        Encoding::Adpcm,
        &[
            ("Adpcm", Encoding::Adpcm),
            ("Pcm16", Encoding::Pcm16),
            ("Pcm8", Encoding::Pcm8),
        ],
    )
}

/// Settings every sound has.
struct Common {
    player: Option<String>,
    volume: u8,
    player_priority: u8,
    actor_player: u8,
    user_param: u32,
    pan_mode: PanMode,
    pan_curve: PanCurve,
    front_bypass: bool,
    sound_3d: Option<Sound3d>,
}

fn common(item: &Item<'_>, warnings: &mut Vec<String>) -> Result<Common, BuildError> {
    for extra in ["UserParameter1", "UserParameter2", "UserParameter3"] {
        if item.number::<u32>(extra, 0)? != 0 {
            warnings.push(format!(
                "{} `{}`: `{extra}` is left out, as the manifest has one user parameter",
                item.kind, item.name
            ));
        }
    }
    let sound_3d = match item.node.path(&["Parameters", "Sound3D"]) {
        None => None,
        Some(n) => {
            let f = |name: &str, d: bool| flag(n, name, d).map_err(|m| item.fail(m));
            Some(Sound3d {
                volume: f("Enable3DVolume", true)?,
                priority: f("Enable3DPriority", true)?,
                pan: f("Enable3DPan", true)?,
                surround_pan: f("Enable3DSurroundPan", true)?,
                filter: f("Enable3DFilter", false)?,
                decay_ratio: number(n, "DecayRatio3D", 0.5).map_err(|m| item.fail(m))?,
                decay_curve: match n.param("DecayCurve3D") {
                    None | Some("Log") => DecayCurve::Log,
                    Some("Linear") => DecayCurve::Linear,
                    Some(t) => return Err(item.fail(format!("unknown `DecayCurve3D` `{t}`"))),
                },
                doppler_factor: number(n, "DopplerFactor3D", 0).map_err(|m| item.fail(m))?,
            })
        }
    };
    Ok(Common {
        player: item.target("PlayerReference").map(str::to_string),
        volume: item.number("Volume", 96)?,
        player_priority: item.number("PlayerPriority", 64)?,
        actor_player: item.number("ActorPlayer", 0)?,
        user_param: item.number("UserParameter", 0)?,
        pan_mode: item.choice(
            "PanMode",
            PanMode::Dual,
            &[("Dual", PanMode::Dual), ("Balance", PanMode::Balance)],
        )?,
        pan_curve: item.choice(
            "PanCurve",
            PanCurve::Sqrt,
            &[
                ("Sqrt(-3dB)", PanCurve::Sqrt),
                ("Sqrt(0dB)", PanCurve::Sqrt0Db),
                ("Sqrt(0dB,Clamp)", PanCurve::Sqrt0DbClamp),
                ("SinCos(-3dB)", PanCurve::Sincos),
                ("SinCos(0dB)", PanCurve::Sincos0Db),
                ("SinCos(0dB,Clamp)", PanCurve::Sincos0DbClamp),
                ("Linear(-6dB)", PanCurve::Linear),
                ("Linear(0dB)", PanCurve::Linear0Db),
                ("Linear(0dB,Clamp)", PanCurve::Linear0DbClamp),
            ],
        )?,
        front_bypass: item.flag("FrontBypass", false)?,
        sound_3d,
    })
}

/// Fills the settings every sound has into a manifest sound.
macro_rules! sound {
    ($ty:ident, $c:expr, $name:expr, { $($field:ident: $value:expr),* $(,)? }) => {{
        let c = $c;
        $ty {
            name: $name,
            id: None,
            player: c.player,
            volume: c.volume,
            player_priority: c.player_priority,
            actor_player: c.actor_player,
            user_param: c.user_param,
            remote_filter: 0,
            pan_mode: c.pan_mode,
            pan_curve: c.pan_curve,
            front_bypass: c.front_bypass,
            sound_3d: c.sound_3d,
            $($field: $value,)*
        }
    }};
}

struct Reader {
    /// Folder that source paths count from.
    base: PathBuf,
    timebase: u16,
    project: Project,
    warnings: Vec<String>,
}

impl Reader {
    fn stream(&mut self, node: &Node) -> Result<(), BuildError> {
        let item = Item::new(node, "stream sound")?;
        let c = common(&item, &mut self.warnings)?;
        let mut tracks = Vec::new();
        for t in node.items("StreamSoundTrack") {
            let track = Item {
                node: t,
                kind: "track of stream sound",
                name: item.name.clone(),
            };
            tracks.push(StreamTrack {
                source: track.path(&self.base)?,
                volume: track.number("Volume", 127)?,
                pan: track.number("Pan", 64)?,
                surround_pan: track.number("SurroundPan", 0)?,
                front_bypass: track.flag("FrontBypass", false)?,
                filters: filters(&track)?,
                sends: sends(t).map_err(|m| track.fail(m))?,
            });
        }
        let sound = sound!(StreamSound, c, item.name.clone(), {
            tracks: tracks,
            encoding: encoding(&item)?,
            looping: Default::default(),
            pitch: item.number("Pitch", 1.0)?,
            sends: sends(node).map_err(|m| item.fail(m))?,
            path: None,
            file: None,
            prefetch: None,
        });
        self.project.streams.push(sound);
        Ok(())
    }

    fn wave_set(&mut self, node: &Node) -> Result<(), BuildError> {
        let set = Item::new(node, "wave sound set")?;
        let wave_archive = match set.target("WaveArchiveReference") {
            None | Some("(AutoShared)") => None,
            Some(w) => Some(w.to_string()),
        };
        self.project.wave_sound_sets.push(WaveSoundSet {
            name: set.name.clone(),
            id: None,
            wave_archive,
            file: None,
            list_wave_archives: true,
        });
        for n in node.items("WaveSound") {
            let item = Item::new(n, "wave sound")?;
            let c = common(&item, &mut self.warnings)?;
            let sound = sound!(WaveSound, c, item.name.clone(), {
                set: set.name.clone(),
                source: Some(item.path(&self.base)?),
                index: None,
                encoding: encoding(&item)?,
                looping: Default::default(),
                pan: item.number("Pan", 64)?,
                surround_pan: item.number("SurroundPan", 0)?,
                pitch: item.number("Pitch", 1.0)?,
                release: item.number("EnvelopeRelease", 127)?,
                channel_priority: item.number("ChannelPriority", 64)?,
                release_priority_fixed: item.flag("ReleasePriorityFixed", false)?,
                filters: filters(&item)?,
                sends: sends(n).map_err(|m| item.fail(m))?,
            });
            self.project.wave_sounds.push(sound);
        }
        Ok(())
    }

    fn sequence(&mut self, node: &Node, set: Option<&str>) -> Result<(), BuildError> {
        let item = Item::new(node, "sequence sound")?;
        let c = common(&item, &mut self.warnings)?;
        let banks = node
            .path(&["Parameters", "SoundSetBankReferences"])
            .into_iter()
            .flat_map(|b| b.all("SoundSetBankReference"))
            .filter_map(|b| b.attribute("Target").filter(|t| !t.is_empty()))
            .map(str::to_string)
            .collect();
        let sound = sound!(SequenceSound, c, item.name.clone(), {
            source: item.path(&self.base)?,
            label: item.text("StartPosition").filter(|s| !s.is_empty()).map(str::to_string),
            start_offset: None,
            banks: banks,
            tracks: None,
            alloc_tracks: None,
            channel_priority: item.number("ChannelPriority", 64)?,
            release_priority_fixed: item.flag("ReleasePriorityFixed", false)?,
            set: set.map(str::to_string),
            timebase: self.timebase,
        });
        self.project.sequences.push(sound);
        Ok(())
    }

    fn sequence_set(&mut self, node: &Node) -> Result<(), BuildError> {
        let set = Item::new(node, "sequence sound set")?;
        self.project.sequence_sets.push(SequenceSet {
            name: set.name.clone(),
            id: None,
        });
        for n in node.items("SequenceSound") {
            self.sequence(n, Some(&set.name))?;
        }
        Ok(())
    }

    fn bank(&mut self, node: &Node) -> Result<(), BuildError> {
        let item = Item::new(node, "bank")?;
        self.project.banks.push(Bank {
            name: item.name.clone(),
            id: None,
            source: item.path(&self.base)?,
            wave_archives: match item.target("WaveArchiveReference") {
                None | Some("(AutoShared)") => Vec::new(),
                Some(w) => vec![w.to_string()],
            },
            list_wave_archives: true,
            encoding: Encoding::Adpcm,
        });
        Ok(())
    }

    fn player(&mut self, node: &Node) -> Result<(), BuildError> {
        let item = Item::new(node, "player")?;
        self.project.players.push(Player {
            name: item.name.clone(),
            id: None,
            max_sounds: item.number("PlayerSoundLimit", 1)?,
            heap_size: Some(item.number("PlayerHeapSize", 0)?),
        });
        Ok(())
    }

    fn wave_archive(&mut self, node: &Node) -> Result<(), BuildError> {
        let item = Item::new(node, "wave archive")?;
        let load_individually = match item.text("WaveArchiveLoadType") {
            None | Some("Whole") => false,
            Some("Individual") => true,
            Some(t) => return Err(item.fail(format!("unknown `WaveArchiveLoadType` `{t}`"))),
        };
        self.project.wave_archives.push(WaveArchive {
            name: item.name.clone(),
            id: None,
            file: None,
            load_individually,
            anonymous: false,
            waves: Vec::new(),
        });
        Ok(())
    }

    fn group(&mut self, node: &Node) -> Result<(), BuildError> {
        let item = Item::new(node, "group")?;
        let output = match item.text("GroupOutputType") {
            None | Some("Embedding") => GroupOutput::Embed,
            Some("Link") => GroupOutput::Link,
            Some(t) => return Err(item.fail(format!("unknown `GroupOutputType` `{t}`"))),
        };
        let mut items = Vec::new();
        for g in node.items("GroupItem") {
            let Some(target) = g
                .path(&["Parameters", "TargetItemReference"])
                .and_then(|t| t.attribute("Target"))
                .filter(|t| !t.is_empty())
            else {
                continue;
            };
            match g.param("GroupItemRegisterType") {
                None | Some("All") => {}
                Some(t) => self.warnings.push(format!(
                    "group `{}`: `{target}` is registered as `{t}`, and the build adds all of its files",
                    item.name
                )),
            }
            items.push(GroupItem::new(target));
        }
        self.project.groups.push(Group {
            name: item.name.clone(),
            id: None,
            output,
            items,
            without: Vec::new(),
        });
        Ok(())
    }

    /// Reads every item of a sound set file, folders included.
    fn items(&mut self, node: &Node) -> Result<(), BuildError> {
        let Some(items) = node.child("Items") else {
            return Ok(());
        };
        for n in items.children.iter().filter(|n| n.enabled()) {
            match n.name.as_str() {
                "SoundSetItemFolder" => self.items(n)?,
                "StreamSound" => self.stream(n)?,
                "WaveSoundSet" => self.wave_set(n)?,
                "SequenceSoundSet" => self.sequence_set(n)?,
                "SequenceSound" => self.sequence(n, None)?,
                "SoundSetBank" => self.bank(n)?,
                "Player" => self.player(n)?,
                "WaveArchive" => self.wave_archive(n)?,
                "Group" => self.group(n)?,
                other => self
                    .warnings
                    .push(format!("`{other}` items are not read, and are left out")),
            }
        }
        Ok(())
    }
}

/// Reads a SoundMaker project; source paths are written to count from the folder `manifest_dir`.
pub fn import(cspj: &Path, manifest_dir: &Path) -> Result<Imported, BuildError> {
    let root = read(cspj)?;
    let project = root
        .path(&["SoundProject", "Body", "SoundProject"])
        .ok_or_else(|| err(format!("{}: not a SoundMaker project", cspj.display())))?;
    let dir = cspj.parent().unwrap_or(Path::new(""));
    let player = |name: &str, default: u16| -> Result<u16, BuildError> {
        project
            .child("SoundArchivePlayer")
            .map_or(Ok(default), |p| number(p, name, default))
            .map_err(|m| err(format!("{}: {m}", cspj.display())))
    };
    let convert = project.child("Convert");
    let text = |name: &str| convert.and_then(|c| c.param(name));
    let timebase: u16 = convert
        .map_or(Ok(96), |c| number(c, "SmfTimebase", 96))
        .map_err(|m| err(format!("{}: {m}", cspj.display())))?;
    let streams = player("SoundArchivePlayerStreamSoundCount", 4)?;
    let wave_sounds = player("SoundArchivePlayerWaveSoundCount", 16)?;
    let mut reader = Reader {
        base: PathBuf::new(),
        timebase,
        project: Project {
            archive: ArchiveSettings {
                platform: Platform::Ctr,
                version: VERSION.into(),
                string_table: text("ExcludeStringTable") != Some("True"),
                stream_dir: text("ExternalFileDirectoryPath")
                    .filter(|t| !t.is_empty())
                    .unwrap_or("stream")
                    .replace('\\', "/"),
                stream_version: Some(VERSION.into()),
                layout: None,
                // SoundMaker has no track limits, and sets them to the sound counts.
                limits: Limits {
                    sequences: player("SoundArchivePlayerSequenceSoundCount", 16)?,
                    sequence_tracks: player("SoundArchivePlayerSequenceTrackCount", 32)?,
                    streams,
                    stream_tracks: streams,
                    stream_channels: player("SoundArchivePlayerStreamChannelCount", 8)?,
                    stream_buffer_times: player("SoundArchivePlayerStreamBufferTimes", 1)?,
                    wave_sounds,
                    wave_sound_tracks: wave_sounds,
                },
            },
            ..Project::default()
        },
        warnings: Vec::new(),
    };
    let manifest_dir = absolute(manifest_dir)?;
    let sets = project.child("ProjectSoundSets").into_iter();
    for set in sets.flat_map(|s| s.all("ProjectSoundSet")) {
        let Some(path) = set.param("FilePath").filter(|p| !p.is_empty()) else {
            continue;
        };
        let path = dir.join(path.replace('\\', "/"));
        let file = read(&path)?;
        let body = file
            .path(&["SoundSet", "Body", "SoundSet"])
            .ok_or_else(|| err(format!("{}: not a SoundMaker sound set", path.display())))?;
        reader.base = relative(
            &absolute(path.parent().unwrap_or(Path::new("")))?,
            &manifest_dir,
        );
        reader.items(body)?;
    }
    Ok(Imported {
        project: reader.project,
        warnings: reader.warnings,
    })
}
