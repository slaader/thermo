# Thermo

CPU, GPU, memory and temperature monitor for macOS (Apple Silicon) and Windows 11 x64, with per-process charts and remote monitoring.

See [Releases](https://github.com/slaader/thermo/releases) for available downloads.

On macOS, connected clients can show the three processes holding the most memory over the past minute. CPU usage appears only for processes that kept using at least a quarter of one core. [How Thermo measures process usage](Docs/DATA-0.8.md).

- **macOS:** unzip, then run `zsh Thermo.app/Contents/Resources/install-local.sh ./Thermo.app`. Administrator access is required; the app is ad-hoc signed and not notarized.
- **Windows:** run the MSI as administrator (currently unsigned).
- **Windows CPU temperature:** install [PawnIO separately](https://github.com/namazso/PawnIO.Setup/releases/latest) ([official site](https://pawnio.eu)). Thermo does not bundle or install the driver.

[CLI](Docs/CLI.md) · [Windows setup](Docs/WINDOWS-INSTALL.md) · [Updates](Docs/UPDATES.md) · [Changelog](CHANGELOG.md)
