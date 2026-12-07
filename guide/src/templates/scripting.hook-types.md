## Hook types

Init, pre, and post hook scripts run against a temporary copy of the template.
During these phases, relative paths in `file::` calls and the working directory
for [system commands] refer to this copy.

### Init

- Init hooks run before project names are finalized and before template
  placeholders and conditional configuration are evaluated.
- The variables `crate_type`/`authors`/`username`/`os-arch` and `is_init` are available.
- The variable `project-name` *may* be available.

  And only if `cargo-generate` was called with the `--init` flag, in which case it is the raw user input.

- The variable `project-name` may be set - avoiding a user prompt!

  The variable will still be subject for case changes to fit with the rust/cargo expectations.

  The `--name` parameter still decides the final destination dir (together with the the `--init` flag),
  in order not to confuse the user.

### Pre

Pre hooks run after Cargo Generate resolves placeholders in `cargo-generate.toml`
and applies conditional configuration, and before Liquid expands template file
names and contents.

Use a pre hook to set variables for Liquid rendering or to rename or remove
files before expansion. Conditional configuration has already been applied at
this point. The [hooks example] uses a pre hook to replace `README.md` with
another file before expansion.

### Post

Post hooks run after Liquid expands file names and contents in the temporary
copy. Use a post hook to work with the rendered names or contents. Cargo Generate
copies the files to the destination after the post hooks succeed.

### Final

> Available since version 0.27.0

Final hooks run in the generated project's destination after files have been copied,
workspace membership and formatting have been handled, and Git has been initialized
when requested. Use them for tasks that depend on the destination, such as
`direnv allow` or an initial Git commit.

```toml
[hooks]
final = ["final-script.rhai"]
```

Scripts and their imports are read from the temporary template, and configured hook
scripts are excluded from the generated output. The `file` functions and system
commands operate in the destination directory. Template variables remain available.
[System commands](scripting.system-commands.md) retain their usual confirmation and
`--allow-commands` behavior.

Unlike pre and post hooks, a failing final hook leaves the generated project in place.
With `--init`, final hooks can modify existing destination files; those changes are not
rolled back if a later hook fails. With `--test`, final hooks run in the temporary
expanded project before the test command, rather than in the template author's directory.

### Named hooks

> Available since version [0.26.0](https://github.com/cargo-generate/cargo-generate/releases/tag/v0.26.0)

Most entries in `[hooks]` are paths to `.rhai` files. One is not: `fmt` names the built-in
[formatting](formatting.md) step rather than a script.

```toml
[hooks]
post = ["fmt"]
```

- The identifier only has meaning in `post`. In `init`, `pre` or `final` it is ignored with a warning.
- The formatting step runs on the *final destination* rather than the temporary template,
  before any final script hooks.
- Listing it re-enables formatting for a template that set `fmt = false`.
- The name is reserved, so a hook script cannot use it. Any other name, `fmt.rhai` included,
  behaves normally.

[hooks example]: https://github.com/cargo-generate/cargo-generate/tree/main/example-templates/hooks
[system commands]: scripting.system-commands.md
