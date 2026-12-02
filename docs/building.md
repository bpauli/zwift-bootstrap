# Build zwift-bootstrap from source

You need these steps only to build zwift-bootstrap yourself. The AUR package, the APT package, the RPM package and the release files contain the compiled binary. See [Install](../README.md#install).

## Requirements

- Rust 1.95 or later.
- The MinGW-w64 C compiler. It builds the two Windows DLLs that `launch` writes next to `ZwiftApp.exe`: `libusb0.dll` for ANT+ sensors and the replacement `BleWin10Lib.dll` for Bluetooth LE sensors. The binary contains both DLLs. Set `MINGW_CC` to use a different C compiler.
- The D-Bus development files. The Bluetooth LE bridge talks to BlueZ through D-Bus.
- The WebKitGTK 4.1 and GTK 3 development files, for the login window `zwift-bootstrap-login`. Only this helper links them. To build without the helper, see "Build without the login window".

On Arch Linux:

```sh
pacman -S rust mingw-w64-gcc dbus webkit2gtk-4.1 gtk3
```

On Debian and Ubuntu:

```sh
apt install gcc-mingw-w64-x86-64 libdbus-1-dev pkg-config libwebkit2gtk-4.1-dev libgtk-3-dev
```

On Fedora:

```sh
dnf install rust cargo mingw64-gcc dbus-devel pkgconf-pkg-config webkit2gtk4.1-devel gtk3-devel
```

If the Rust package of your release is older than 1.95, install Rust with [rustup](https://rustup.rs).

## Build and install

```sh
cargo install --path .
```

This puts `zwift-bootstrap`, the Bluetooth LE helper `zwift-bootstrap-ble` and the login window `zwift-bootstrap-login` in `~/.cargo/bin`. Give the helper its capability, see the README, "Bluetooth LE sensors":

```sh
sudo setcap cap_net_admin+ep ~/.cargo/bin/zwift-bootstrap-ble
```

## Build without the login window

```sh
cargo install --path . --no-default-features
```

This build needs no WebKitGTK and has no `zwift-bootstrap-login`. `launch` then starts the game with its own login screen.

## Run the tests

CI runs these commands on each push:

```sh
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
xvfb-run -a cargo test --locked --test cli -- --ignored
```

The last command tests the real login window. It needs a display, here the virtual display of Xvfb (package `xvfb` on Debian and Ubuntu, `xorg-server-xvfb` on Arch Linux).
