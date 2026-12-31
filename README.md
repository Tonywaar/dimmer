# Dimmer

A small monitor in the tray of Windows 11: the brightness of each screen, night light and HDR.

- Build: `cargo build --release`, then copy `target/release/Dimmer.exe` next to this file.
- External monitors are set through DDC/CI, which has to be on in the menu of the monitor.
- Right click on the icon: start with Windows, display settings, exit.

Parts of the code for brightness and night light come from [Smooth](https://github.com/fursonek/smooth), so the licence is
the same: GPL-3.0.
