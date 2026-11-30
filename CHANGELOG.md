# Changelog

All crates in this workspace share one version. From 1.0.0 on, they follow [Semantic Versioning](https://semver.org/).

## 1.0.0

The public API is now stable. Enums and settings structs that may grow are `#[non_exhaustive]`, so later minor
releases can add to them.

### Added

- `sarkit-ffi`: a C interface to the engine, with the `sarkit.h` header and an example C program.
- `envelope::volume_ratio` and `envelope::VOLUME_RATIOS` in `sarkit-engine`: the console's 0.1 dB volume table.
- `BuildError::message`, `BankTomlError::message`, `BankXmlError::message` and `Sf2ImportError::message`.
- `convert::xml::XmlError`.
- `sarkit_output::DeviceError` and `sarkit_output::UnsupportedFormat`.
- `FileError` in `sarkit-engine` now implements `std::error::Error`.
- Every library crate has a crate-level example and denies missing docs.
- CI runs `cargo semver-checks` on each pull request.
- New fuzz targets for the MML, MIDI, SoundFont, bank TOML, project TOML and patch TOML parsers.

### Changed

- Envelope gain is read from the console's volume table, as the console does. Levels below 0 dB rise by at most
  0.1 dB, so renders differ very slightly from 0.4.
- The volume, sine, sustain, attack and biquad tables are generated from formulas at build time. Their values are
  unchanged.
- `patch` accepts sounds that start just past a label's `alloctrack`.
- The assembler needs major version 1 in `#version`.

### Fixed

- The MIDI compiler no longer allocates one buffer per bar of a long silence.
- The assembler limits expression nesting to 64 levels, so deep nesting no longer overflows the stack.
- The SoundFont importer rejects a RIFF size below 4 instead of panicking.

### Breaking changes

Matching on these enums now needs a `_` arm:

- `sarkit-format`: `Flavor`, `FileKind`, `PathSeg`, `wav::Codec`.
- `sarkit-codec`: `Error`.
- `sarkit-engine`: `Interpolation`, `MasterMode`, `Quality`, `LfoTarget`, `seq::Kind`, `RenderError`, `BankError`,
  `StreamError`, `FileError`, `LoadError`, `WaveSoundError`.
- `sarkit-convert`: `WavFormat`, `mml::Problem`, `Sf2Error`, `CompileError`, `MidiError`, `AudioError`.
- `sarkit-build`: `manifest::Encoding`, `manifest::BiquadType`, `manifest::ItemKind`.
- `sarkit-output`: `Command`, `Error`.

These structs can no longer be built with a struct literal outside their crate. Start from `Default::default()` (or
`CompileOptions::new`) and set fields:

- `sarkit-engine`: `EngineConfig`, `PlayOptions`, `RenderOptions`, `Rendered`, `seq::Stats`.
- `sarkit-convert`: `CompileOptions`, `Compiled`, `MidiOptions`, `MidiExport`, `sf2_import::ImportOptions`,
  `sf2_import::Imported`, `asm::AsmError`.
- `sarkit-build`: `UnpackOptions`, `Unpacked`, `PatchOptions`, `Patched`, `SizeReport`, `Built`, `import::Imported`,
  `ManifestError`.

```rust
let mut config = EngineConfig::default();
config.sample_rate = 44_100;
```

Error types:

- `sarkit-build`: `unpack`, `decode::decode`, `decode::decode_wave`, `decode::decode_stream`, `ids::c_header`,
  `ids::rust_consts` and `manifest::assign_ids` return `BuildError` instead of `String`.
- `sarkit-build`: `manifest::assign_ids` takes any `AsRef<str>` name instead of `&String`.
- `sarkit-build`: the field of `BuildError` is private. Use `message()` or `Display`.
- `sarkit-convert`: the fields of `BankTomlError`, `BankXmlError` and `Sf2ImportError` are private. Use `message()`
  or `Display`.
- `sarkit-convert`: `xml::parse` returns `XmlError` instead of `String`.
- `sarkit-output`: `Error::Device` holds a `DeviceError` and `Error::Format` holds an `UnsupportedFormat`, so `cpal`
  types are no longer part of the API. `From<cpal::Error> for Error` is gone.
