# Third-party notices

Legion Rust refers to Lenovo Legion Toolkit commit
`ab16eb1b7972eee998cd845a7ca0b2c5c5e67997` for Lenovo firmware interfaces.
Its license is GPL-3.0 with a plugin-linking exception. The project reference
and license are linked in the README.

`Cargo.lock` records the exact versions used to build the binaries. The
corresponding source distributions are available from the crate registry.
The Windows installer includes a resolved dependency index and the license
files from those distributions in the installed `licenses` directory.

The installer uses the Inno Setup engine. Its license is included in
`licenses/Inno-Setup-LICENSE.txt`.

The installer includes the Simplified Chinese translation maintained by
Zhenghan Yang (Kira) from the Inno Setup `is-6_7_4` source tree. The vendored
language file and its license are in `installer/languages/`.
