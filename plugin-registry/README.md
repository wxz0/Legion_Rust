# Legion Rust plugin registry

Legion Rust installs the game's library scanner from signed GitHub Release
assets. The scanner supports Steam and player-selected library directories.
Plugins remain disabled until the user grants the declared permission.

- `plugins/official` contains plugins maintained with Legion Rust.
- `plugins/community` accepts source contributions for review.
- `templates` contains examples for discovery and development event plugins.

## Release configuration

Set the repository's finalized `LICENSE`. Create the protected
`plugins-release` environment with an independent Ed25519 public key in
`LEGION_PLUGIN_PUBLIC_KEY` (32 raw bytes encoded as 64 hex characters) and
its PEM private key in the `LEGION_PLUGIN_SIGNING_KEY` secret. Embed the
same public key when building Legion Rust.

Tag the reviewed source commit with `<plugin-id>-v<version>`, where the
version matches the manifest. The workflow validates and signs the package,
verifies draft assets after upload, then publishes the package and updates
the signed `catalog` release. The catalog and its signature are separate
GitHub attachments. Clients must accept the pair only after verifying the
exact catalog bytes against the signature.

For local checks, build the current LegionCLI from the main repository and
run `scripts/pack-plugin.ps1` without `-Sign`, then
`scripts/verify-artifacts.ps1 -Unsigned` on the resulting directory.
