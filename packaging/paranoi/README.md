# Paranoi Shell

A personal build of Gentle Shell GPUI (MIT), not affiliated with or endorsed by its authors.

What it changes, on branch `paranoi`:

- The title bar's music button works on native Windows, with the [paranoi-stream](https://github.com/PedroDavidDD/paranoi-stream) player.
- Its own name, icon and portrait instead of the rose (`build-art.py` regenerates them).
- It installs beside the official app and never updates itself from the official releases. Both share the same settings and only one runs at a time.

## Build

The `Paranoi Windows build` workflow tests and packages it on every push to `paranoi`; the installer is the run's `paranoi-shell-windows` artifact.

## Take a new official version

```bash
git fetch upstream --tags
git merge vX.Y.Z
```

Then set `version = "X.Y.Z-paranoi.1"` in `Cargo.toml` and the four workspace crates in `Cargo.lock`. The suffix is what turns automatic updates off.
