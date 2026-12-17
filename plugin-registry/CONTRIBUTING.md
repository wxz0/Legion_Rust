# Contributing plugins

Submit readable UTF-8 Lua and a manifest declaring only the permissions and
game sources the plugin uses. Add a sanitized fixture for every new source
or parsing rule. Use fictional account names and redact machine-specific paths
and credentials from fixtures.

Game discovery scripts run in the Legion Rust Lua sandbox. Use the host's
bounded directory, text and candidate APIs. Directory access requires the
user's approval. Keep each source independent and handle malformed inputs
without throwing away other sources' results.

Pull-request CI checks package paths, text, deterministic archive creation,
the host sandbox and sample regressions. Reviewers also check the source and
data files for hidden, obfuscated or undeclared behavior before signing.
Community event templates are for local development with the legacy event
host.
