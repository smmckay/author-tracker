# CLAUDE.md

## Settings

Every setting the app reads from the environment must have an entry in `.env.example`:

- Uncommented if the setting is required, commented out if it's optional.
- Given its default value, if it has one (`# PORT=80`). Leave the value empty if it has none.
- With a comment above it that says what the setting does and when someone might want to
  change it.

When you add, remove, rename or change the default of a setting, update `.env.example`, the
settings table in `README.md` and the options in the NixOS module (`nix/module.nix`) in the same
change.
