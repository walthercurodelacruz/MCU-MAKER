# MCU Maker Simulator for VS Code

<p align="left">
  <img src="https://img.shields.io/badge/MCU%20Maker-v1.4.0-10B981?style=for-the-badge&logo=semanticrelease&logoColor=white" alt="MCU Maker v1.4.0" />
  <img src="https://img.shields.io/badge/VS%20Code-Extension%20v1.4.0-007ACC?style=for-the-badge&logo=visualstudiocode&logoColor=white" alt="VS Code Extension" />
  <img src="https://img.shields.io/badge/License-GNU%20AGPLv3-2563EB?style=for-the-badge&logo=gnu&logoColor=white" alt="GNU AGPLv3" />
  <img src="https://img.shields.io/badge/Desarrollador-Walther%20Curo%20De%20La%20Cruz-06B6D4?style=for-the-badge&logo=github&logoColor=white" alt="Desarrollador" />
</p>

100% local, offline, and open-source Arduino, ATtiny85, RP2040, and ESP32 simulator inside VS Code (part of **MCU Maker Suite v1.4.0**, developed by **Walther Curo De La Cruz**, based on Velxio.dev). Compile your sketch against the local Rust backend (`mcu-maker-server`), watch it run in a side-by-side WebView, and stream serial UART to the integrated terminal — no cloud account, no subscription, and no internet connection required.

## Requirements

- VS Code 1.85 or newer.
- Local **MCU Maker Suite v1.4.0** installation (Windows or Linux) or compiled `mcu-maker-server` binary with bundled offline cores.

## Getting Started

1. Open a folder containing `mcu_maker.toml` or `diagram.json` (or run **`MCU Maker: Open Simulator`** from the Command Palette).
2. Pick one of the **9 canonical boards** using **`MCU Maker: Select Board`** (`arduino-uno`, `arduino-nano`, `arduino-mega`, `attiny85`, `raspberry-pi-pico`, `pi-pico-w`, `esp32`, `esp32-s3`, `esp32-c3`).
3. Run **`MCU Maker: Run Simulation`** (or click the Play icon on `.ino` / `.py` files) to compile locally and start the simulation.

## Commands

| Command | Description |
|---|---|
| `MCU Maker: Open Simulator` | Open the side-by-side simulator panel. |
| `MCU Maker: Compile Sketch` | Compile the active project locally via `mcu-maker-server`. |
| `MCU Maker: Run Simulation` | Compile and start the simulation offline. |
| `MCU Maker: Stop Simulation` | Stop the current simulation. |
| `MCU Maker: Select Board` | Pick one of the 9 official target boards. |

## Settings

| Setting | Default | Description |
|---|---|---|
| `mcu_maker.defaultBoard` | `arduino-uno` | Default board when none is configured in `mcu_maker.toml`. |
| `mcu_maker.autoStartBackend` | `true` | Automatically start the local Rust compilation backend when needed. |
| `mcu_maker.backendPort` | `0` | Fixed port for the local backend (`0` = auto-assign / detect). |
| `mcu_maker.arduinoCliPath` | `""` | Path to `arduino-cli` executable (leave empty to auto-detect bundled offline CLI). |

## License

Distributed under the **[GNU Affero General Public License v3.0 (GNU AGPLv3)](LICENSE)**.
