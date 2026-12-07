# zwift-bootstrap: Zwift on Linux

Run Zwift on Linux without the Windows launcher. The binary `zwift-bootstrap` installs and updates the Zwift game files directly from the Zwift CDN. Then it starts `ZwiftApp.exe` with Wine. Your Bluetooth LE and ANT+ sensors connect to the game without the Zwift Companion app. You do not need the Windows launcher, .NET or WebView2 in your Wine prefix.

![Zwift on the Champs-Élysées, started with zwift-bootstrap on Linux, next to a browser and a terminal](docs/screenshot.png)

This is an unofficial project. It is not made, supported or approved by Zwift, Inc. "Zwift" is a trademark of Zwift, Inc. Zwift can change its update format at any time, and then this tool stops working until it is updated. You need your own Zwift account.

## What it does

- **Install and update.** Reads the current game version from the Zwift CDN, downloads only the files that changed, and checks the length and CRC-32 of every file. The install directory changes only after all files have passed. An interrupted run continues on the next run.
- **Start the game.** Runs `ZwiftApp.exe` through Wine from the install directory. You log in to Zwift one time in a login window. At each later start, the game gets a new token from your session and does not ask for your password.
- **Check the files.** `verify` compares every installed file with the manifest.

## Zwift on Linux: zwift-bootstrap, netbrain/zwift, Lutris and Bottles

All ways to run Zwift on Linux run the Windows game with Wine. They differ in how they install the game and how your sensors reach it.

| | zwift-bootstrap | [netbrain/zwift](https://github.com/netbrain/zwift) | Lutris or Bottles |
|---|---|---|---|
| Where Wine runs | On your system | In a Docker or Podman container | On your system |
| Game install and updates | From the Zwift CDN, without the Windows launcher | Comes with the container image | With the Zwift Windows launcher in Wine |
| Bluetooth LE sensors | Through BlueZ, from the pairing screen of the game | Through the Zwift Companion app, or a trainer as a bridge | Through the Zwift Companion app as a bridge |
| ANT+ USB sticks | Yes | No | No |
| Install | Packages for Arch Linux (AUR), Debian, Ubuntu and Fedora | Install script and container image | The Lutris or Bottles app |

- **No Windows launcher.** The launcher needs .NET and WebView2 in the Wine prefix, and these installs often fail. zwift-bootstrap gets the game files directly from the Zwift CDN.
- **Bluetooth LE sensors in the game.** Wine cannot run the Bluetooth LE library of the game. zwift-bootstrap connects your trainer and sensors through BlueZ, from the pairing screen of the game. You do not need the Zwift Companion app as a bridge.
- **ANT+ USB sticks.** Wine has no driver for ANT sticks. zwift-bootstrap sends the ANT+ traffic through the Linux serial device of the stick.
- **No container.** Wine runs on your system, with your GPU driver and tools such as `gamemoderun` and MangoHud.

Choose netbrain/zwift if you want Zwift in a container, or several Zwift instances on one machine.

## Requirements

- Linux on x86_64.
- Wine. wine-staging 11 works.
- BlueZ, for Bluetooth LE sensors.
- WebKitGTK 4.1 and GTK 3, for the Zwift login window. The packages install them.

## Install

On Arch Linux, install the package from the AUR:

```sh
yay -S zwift-bootstrap-bin
```

The package also installs `zwift-start` and the desktop entry.

On Debian 12 or later and Ubuntu 22.04 or later, add the APT repository and install the package:

```sh
curl -fsSL https://bpauli.de/apt-packages/key.gpg | sudo tee /usr/share/keyrings/bpauli-apt.gpg > /dev/null
echo "deb [signed-by=/usr/share/keyrings/bpauli-apt.gpg] https://bpauli.de/apt-packages stable main" | sudo tee /etc/apt/sources.list.d/bpauli.list
sudo apt update
sudo apt install zwift-bootstrap
```

On Fedora 41 or later and AlmaLinux 10, add the DNF repository and install the package:

```sh
sudo curl -fsSL -o /etc/yum.repos.d/bpauli.repo https://bpauli.de/rpm-packages/bpauli.repo
sudo dnf install zwift-bootstrap
```

dnf asks you to import the signing key. It is the key of the APT repository, with the fingerprint `D938 19E1 6C12 6779 1909  1714 0B1A E188 72B1 9100`.

The package also installs `zwift-start` and the desktop entry, and gives `zwift-bootstrap-ble` its capability. Red Hat Enterprise Linux 9 and its rebuilds, for example Rocky Linux 9, cannot install the package. They have glibc 2.34, and zwift-bootstrap needs glibc 2.35 or later.

Each release also has the `.deb` file, the `.rpm` file and the binaries as a `.tar.gz` file on its GitHub release page. Put `zwift-bootstrap`, the Bluetooth LE helper `zwift-bootstrap-ble` and the login window `zwift-bootstrap-login` into the same directory, and see "Bluetooth LE sensors" for the capability of the helper. The binaries need the D-Bus library (`libdbus-1`), which most desktops already have. `zwift-bootstrap-login` also needs WebKitGTK 4.1 (`libwebkit2gtk-4.1`). Without it, `zwift-bootstrap` works, and the game shows its own login screen.

To build from source, see [docs/building.md](docs/building.md).

## Usage

```sh
zwift-bootstrap check      # local and server version, size of the next update
zwift-bootstrap install    # first install, about 4.8 GiB
zwift-bootstrap update     # bring an install to the server version
zwift-bootstrap verify     # check all files, exit 1 on a problem
zwift-bootstrap launch     # start the game with Wine
zwift-bootstrap login      # log in to Zwift without a game start
zwift-bootstrap logout     # end the Zwift session and delete it from this computer
zwift-bootstrap graphics   # show or set the graphics profile
```

Options:

- `--dir DIR` sets the install directory. The default is `$XDG_DATA_HOME/zwift` (`~/.local/share/zwift`).
- `--jobs N` sets the number of parallel downloads for `install` and `update`. The default is 8.
- `--window` shows the progress of `install` and `update` in a small window. The window opens only when there is something to download, and it has a **Cancel** button. A cancel stops the command with exit code 130. Without a display, the command shows the progress on stderr only.
- `WINE` sets the Wine command for `launch`. The default is `wine`.
- `WINEPREFIX` sets the Wine prefix for `launch`. The default is `$XDG_DATA_HOME/zwift-wine`.
- `WINE_D3D_CONFIG` sets the Direct3D options of Wine. When the value has no `renderer` key, `launch` adds `renderer=vulkan` on Wine 11.20 and later. See "Video routes".
- `XDG_STATE_HOME` sets the directory of the Zwift session. The default is `~/.local/state`. See "Zwift login".
- Arguments after `--` go to the game, for example `zwift-bootstrap launch -- --some-flag`.

Downloads are staged in `$XDG_CACHE_HOME/zwift/downloads` (`~/.cache/zwift/downloads`).

## Set up Wine

1. Install Wine. On Arch Linux: `pacman -S wine-staging`.
2. Create the prefix and set Windows 10:

   ```sh
   export WINEPREFIX=~/.local/share/zwift-wine
   wineboot -i
   wine winecfg -v win10
   ```

3. Start the game with `zwift-bootstrap launch`.

The game writes its logs and settings to `Documents/Zwift` in the prefix. Wine usually links that folder to `~/Documents`, so look in `~/Documents/Zwift`.

## Desktop entry

`contrib/zwift-start` installs or updates the game and then starts it. `contrib/zwift.desktop` adds Zwift to your application menu.

The first start downloads about 4.8 GiB before the game opens. During the download, a small window shows the progress, the speed and the time that is left. When you click **Cancel**, the download stops and the game does not start. The next start continues the download. A start without an update shows no window. If the update fails, a desktop notification tells you, and the installed version starts.

```sh
install -m755 contrib/zwift-start ~/.local/bin/zwift-start
install -m644 contrib/zwift.desktop ~/.local/share/applications/zwift.desktop
install -Dm644 contrib/zwift.png ~/.local/share/icons/hicolor/192x192/apps/zwift-bootstrap.png
```

The desktop entry uses the Zwift icon from zwift.com.

## Zwift login

The first `launch` opens a "Zwift login" window with the Zwift login page. Log in there one time. zwift-bootstrap keeps the session and gives the game a new token at each start, so the game does not ask for your password. The official Zwift launcher does the same.

zwift-bootstrap does not see or keep your password. It keeps one refresh token in `$XDG_STATE_HOME/zwift-bootstrap/session.json` (`~/.local/state/zwift-bootstrap/session.json`). Only your user can read this file (mode 0600). The login window keeps no cookies. The session ends when you do not start the game for 8 days. Then the login window opens again.

```sh
zwift-bootstrap login      # log in now, without a game start
zwift-bootstrap logout     # end the session at Zwift and delete the file
```

To use a different Zwift account, run `logout` and then `launch` or `login`. When Zwift does not answer, `logout` keeps the file and exits with code 2. Run it again later.

`launch` writes one `login:` line on stderr before the game starts, for example `login: session refreshed`. The game starts with its own login screen when there is no display, no WebKitGTK 4.1 or no network, or when you close the login window. The line tells which of these occurred.

The game gets the token on its command line, as with the official launcher. Other users on the same computer can see the command line of a process, for example with `ps`. So they can see the token while the game runs.

## Graphics profile

Zwift selects its graphics profile (basic, medium, high or ultra) from a table of GPU names. The table does not know many current GPUs, and an unknown GPU gets basic. So before each start, `launch` runs a GPU test of about one second and selects the profile from the result. The result changes with the power state of a laptop, for example on battery.

`launch` writes the result on stderr:

```text
graphics: ultra (GPU test 6.87 ms on AMD Radeon 880M Graphics (radeonsi, ...))
```

To always use one profile and skip the test:

```sh
zwift-bootstrap graphics high    # or basic, medium, ultra
```

To use the GPU test again, run `zwift-bootstrap graphics auto`. `zwift-bootstrap graphics` without a value shows the setting.

`launch` writes the selected profile into all four profile files in `data/configs/`, and keeps copies of the original files in `.zwift-bootstrap/profiles/`. `verify` accepts the changed profile files. If the GPU test fails, the game selects the profile. The limits of the test come from one laptop. Please send a [hardware report](https://github.com/bpauli/zwift-bootstrap/issues/new?template=hardware-report.yml) with the GPU test value and the profile that works well on your computer. See [docs/graphics.md](docs/graphics.md) for the details.

## Graphics tips

- **Laptop battery saver.** On battery, Zwift limits the frame rate to about 20 FPS. Switch off the battery saver in the Zwift settings, or connect the charger.
- **System power profile.** With the `power-saver` profile, the main thread of the game is too slow: the GPU load stays low and the ride stutters (issue #1). Use the `performance` profile, or set it only while the game runs:

  ```sh
  powerprofilesctl launch --profile performance -- zwift-bootstrap launch
  ```

## Video routes

Some routes have a **Video** entry in the route list. For these routes, Zwift needs H.264 video decoding through Direct3D 11. Before each start, `launch` does two things:

- It switches off **Video Screenshots** in the settings file of the game, `Documents/Zwift/prefs.xml` in the Wine prefix. `launch` changes only this one value. The video capture of the game does not work with Wine: it can stop the game at the start of a ride, use all of the RAM, or fill the log.
- On Wine 11.20 and later, it gives Wine the Vulkan renderer for Direct3D (`WINE_D3D_CONFIG=renderer=vulkan`). From Wine 11.20, the default renderer fails the video check of the game. An earlier Wine passes the check with its default renderer, so `launch` does not change the renderer. The game draws with OpenGL. Only the video decoder uses Direct3D, so a ride without video does not change.

`launch` writes the result on stderr, for example:

```text
video: Vulkan renderer for the video decoder, Video Screenshots off
```

You must install these parts yourself:

- The GStreamer H.264 plugins. On Arch Linux: `pacman -S gst-plugins-bad gst-libav`. On Debian and Ubuntu: `apt install gstreamer1.0-plugins-bad gstreamer1.0-libav`. The `.deb` package recommends them, so `apt` installs them with zwift-bootstrap.
- On Wine 11.20 and later, a 64-bit Vulkan driver with H.264 video decoding. On Arch Linux: `vulkan-radeon`, `vulkan-intel` or `nvidia-utils`. On Debian and Ubuntu: `mesa-vulkan-drivers`. On Intel GPUs, you possibly must also set `ANV_VIDEO_DECODE=1`.

These are the `video:` lines:

- `Vulkan renderer for the video decoder, Video Screenshots off`: Wine 11.20 or later. Video routes can work. When this launch wrote the settings file, the line ends with `switched off in` and the path of the file.
- `default renderer (wine-11.0 passes the video check without Vulkan), Video Screenshots off`: Wine before 11.20. Video routes can work with the default renderer.
- `renderer from WINE_D3D_CONFIG (renderer=gl), Video Screenshots off`: you set a renderer, and `launch` does not change it.
- `off at this start (no .../drive_c/users/*/Documents/Zwift/prefs.xml yet; the game makes it at its first start)`: this is the first start in this Wine prefix. The game has no settings file yet, so Video Screenshots can be on, and `launch` does not set the Vulkan renderer. Stop the game and start it again.
- `off (cannot switch off Video Screenshots: ...)`: `launch` cannot read or write the settings file. Correct the cause that the line gives.

`launch` sets the Vulkan renderer only when Video Screenshots is off. On some GPUs, the two together stop the game at the start of each ride. Do not switch on Video Screenshots in the game. `launch` switches it off again at the next start.

`launch` does not change a renderer that you set in `WINE_D3D_CONFIG`. It adds `renderer=vulkan` to other keys: `csmt=0` becomes `csmt=0,renderer=vulkan`. To use the default renderer of Wine:

```sh
WINE_D3D_CONFIG=renderer=gl zwift-bootstrap launch
```

`launch` cannot test the Vulkan driver or the GStreamer plugins. If the game shows a technical error when you select **Video**, look at the decoding check of the game:

```sh
grep VideoDecoderContext ~/Documents/Zwift/Logs/Log.txt
```

`hardware decode supported` tells you that the check passed. `0x887A0004` tells you that Wine found no H.264 decoding. On Wine 11.20 and later, make sure that the `video:` line shows the Vulkan renderer and that your Vulkan driver supports video decoding.

If you set the registry key from an older version of this section, delete it. With the key, Wine uses the Vulkan renderer also when `launch` cannot switch off Video Screenshots:

```sh
WINEPREFIX=~/.local/share/zwift-wine wine reg delete 'HKCU\Software\Wine\AppDefaults\ZwiftApp.exe\Direct3D' /f
```

## ANT+ sensors

Wine has no driver for ANT USB sticks. So `launch` writes its own `libusb0.dll` next to `ZwiftApp.exe`. This file sends the ANT+ traffic of the game through the Linux serial device of the stick. `verify` ignores this file, and game updates do not remove it.

1. Connect the stick. Linux shows it as a serial device, for example `/dev/serial/by-id/usb-Dynastream_Innovations_ANT_USBStick2_123-if00-port0`.
2. Make sure that your user can open the device. Most desktops give access to the logged-in user. If not, add your user to the group of the device: `uucp` on Arch Linux, `dialout` on Debian and Ubuntu.
3. Start the game with `zwift-bootstrap launch` and pair the sensors in the pairing screen.

The DLL uses the first device that matches `/dev/serial/by-id/usb-Dynastream_Innovations_*`. To use a different device, set `ANT_PORT`, for example `ANT_PORT=/dev/ttyUSB1 zwift-bootstrap launch`.

Tested with a Dynastream ANT USBStick2 and a Garmin heart rate strap.

## Bluetooth LE sensors

Wine cannot run the Bluetooth LE library of the game (`BleWin10Lib.dll`). So `launch` replaces `BleWin10Lib.dll` and `BleWin10Lib_fallback.dll` in the install directory with its own DLL, and starts a helper process (`zwift-bootstrap-ble`, installed next to `zwift-bootstrap`). The DLL sends the Bluetooth LE requests of the game to the helper, and the helper does the Bluetooth work through BlueZ. The helper stops when the game stops. `verify` accepts the replaced files. A game update can restore the original files, and the next `launch` replaces them again.

1. Make sure that BlueZ runs and that the Bluetooth adapter is on: `bluetoothctl show` must show `Powered: yes`.
2. Start the game with `zwift-bootstrap launch` and pair the sensors in the pairing screen. You do not have to pair the sensors in Linux first.

The helper listens on `$XDG_RUNTIME_DIR/zwift-bootstrap-ble.sock`. If `XDG_RUNTIME_DIR` is not set, or `zwift-bootstrap-ble` is not next to `zwift-bootstrap`, the game starts without Bluetooth LE, and `launch` writes one warning line. The helper writes its own lines on the stderr of `launch`, and each line starts with `ble-bridge:`. When the helper is ready, it writes `ble-bridge: listening on` and the socket path.

The helper uses the Bluetooth adapter hci0. When there is no hci0, it uses the first adapter. To use a different adapter, for example a USB dongle next to a built-in adapter, set `ZWIFT_BLE_ADAPTER` to the name or to the Bluetooth address of the adapter:

```sh
ZWIFT_BLE_ADAPTER=hci1 zwift-bootstrap launch
ZWIFT_BLE_ADAPTER=00:1A:7D:DA:71:13 zwift-bootstrap launch
```

For a USB dongle, use the address. The kernel can give the dongle a different name (hci number) after a reboot, but the address does not change. Upper case and lower case letters in the address are the same. `bluetoothctl list` shows the addresses of the adapters, and `ls /sys/class/bluetooth` shows the names. The helper writes `ble-bridge: using adapter`, the name and the address of the adapter that it uses, for example `ble-bridge: using adapter hci1 (00:1A:7D:DA:71:13)`. When the adapter is not there, the helper writes `ble-bridge: no Bluetooth adapter` and the name and the address of each adapter that is there, and it tells the game that Bluetooth is off.

### The CAP_NET_ADMIN capability

The `.deb` package and the `.rpm` package give `/usr/bin/zwift-bootstrap-ble` the file capability `cap_net_admin+ep`. With it, the helper asks the kernel for a fast connection interval (30 ms to 50 ms) before each connection to a sensor. Without it, the kernel uses the interval that the sensor prefers, and the service discovery after the connection is slow: a Wahoo KICKR (180 ms) connects in about 25 s and a Wahoo cadence sensor (990 ms) in about 60 s, in place of about 4 s. BlueZ has no D-Bus API for the connection interval, so the helper sends the request on the Bluetooth management socket of the kernel, which accepts it only from a process with `CAP_NET_ADMIN`.

`CAP_NET_ADMIN` lets a process change the network configuration of the system, for example the interfaces, the routes and the Bluetooth controllers. To keep its use small, the helper drops the capability as soon as it has opened the kernel socket. The helper is a separate file because a binary with a file capability runs in secure mode, where glibc removes `LD_PRELOAD`, `LD_LIBRARY_PATH` and `TMPDIR` from the environment, and `zwift-bootstrap launch` must pass these on to Wine for tools such as `gamemoderun` and MangoHud. The game runs without the capability.

If you use the tarball or a source build, set the capability yourself:

```sh
sudo setcap cap_net_admin+ep "$(command -v zwift-bootstrap-ble)"
```

Without the capability, the helper writes `no CAP_NET_ADMIN` into the log of the game once, and the sensors connect at their preferred interval.

Tested with a Wahoo KICKR (power and smart trainer control), a Wahoo cadence sensor and a Garmin HRM-Pro Plus.

## Not tested

If you use one of these, please send a [hardware report](https://github.com/bpauli/zwift-bootstrap/issues/new?template=hardware-report.yml), also when everything works.

- Bluetooth LE sensors and trainers other than the ones above.
- ANT+ sticks other than the ANT USBStick2.
- Riding a video route. Only the decoding check after the login is tested, on an AMD Radeon 880M: with Wine 11.20 and the Vulkan renderer, and with Wine 11.0 and the default renderer.
- Video routes with a Wine before 11.0.
- Frame rate during a ride on hardware other than an AMD Radeon 880M. The limits of the GPU test come from this GPU only.

## How it works

See [docs/protocol.md](docs/protocol.md) for the CDN files, the checksum format, the game start and the Zwift login.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your option.
