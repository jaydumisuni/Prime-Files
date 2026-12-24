<div align="center">
  <img src="assets/icon/prime-files.png" alt="Prime Files" width="112" height="112">

  # Prime Files

  A native Rust file manager for the Prime ecosystem.
</div>

[English](README.md) · [Português](README.pt-BR.md)

## Downloads

[Prime Files releases](https://github.com/jaydumisuni/Prime-Files/releases).

The Linux x86_64 preview is the first qualified release lane. Windows and macOS
packages are not qualified by the Linux preview. Download only from this repository;
updates are manual until an owner-controlled release channel is verified.

To install the Linux preview, extract its tar.gz and run `./install.sh` as your
regular user. Open Prime Files in your application menu. The package verifies its
SHA-256 checksums and does not replace the desktop's existing file manager.

## Features

- Native Prime Glass appearance with custom accent colours and adjustable desktop transparency (fresh-install default 30%, range 0–85%; requires a compositor).
- Tabs, dual panes, details/list/icons/tree views, previews and shortcuts.
- This Machine, expandable local volume navigation, editable folder path,
  Copy Path and Open Terminal Here.
- Native copy with explicit pause/resume, cancel, verification and durable recovery.
- Prime Drop popup, queue, peer file transfer and transfer progress.

Native peer transfer on Linux has been tested. Native AirDrop and Quick Share
interoperability with phones, real physical USB safe-eject, Windows and macOS
are not qualified by the Linux preview.

## Building

Install Rust stable (minimum 1.95) and the platform's GPUI dependencies.

```bash
cargo build --locked --profile dist -p prime-files
```

The executable is under `target/dist/`. Windows candidates also require the
indexer and Inno Setup 6 (`installer/prime-files.iss`). The Windows packaging
workflow is manual and does not automatically publish releases.

## Credits and license

MIT, see [LICENSE](LICENSE). Prime Files builds on Nohrs and the
[CakeDev4k Prime Files](https://github.com/CakeDev4k/prime-files) donor and includes
the MIT RustyFiles nearby-transfer implementation; original notices are retained.
The Prime OS adaptation and Prime Drop changes are maintained in this repository.
