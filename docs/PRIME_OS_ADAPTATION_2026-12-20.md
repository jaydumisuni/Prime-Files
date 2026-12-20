# Prime Files — Prime OS adaptation

Status: **ADOPTED / ACTIVE PORTABILITY LANE**

## Decision

Prime Files is the native file-management family for Prime OS Desktop and Prime OS Mobile.

This repository preserves the donor's useful file-management features while replacing platform-specific implementation where Prime already owns the capability. It is not a second storage authority, terminal, update engine, hardware observer, or application launcher authority.

## Proven donor generation

- Evaluated donor: `CakeDev4k/prime-files`
- Donor commit: `281227cec5b68373506edcfebc0331b9da920847`
- Donor license: MIT
- Original lineage also derives from RustyFiles/Nohrs.
- The existing `jaydumisuni/Prime-Files/main` fork has unrelated Git history and remains preserved. Prime adaptation work is carried on this branch rather than force-replacing main.

## Prime ownership boundaries

Prime Files owns:
- file/folder browsing and mutation UX;
- tabs, panes, views and per-folder presentation state;
- previews and archive/document/model inspection;
- file operation history/trash UX;
- open/save/folder picker surfaces;
- local and provider-backed file navigation;
- file-oriented search presentation.

Prime Files consumes, but does not replace:
- Prime Storage Intelligence for mechanical storage/index/accounting truth;
- Prime Search for system-wide search authority;
- Prime Terminal for terminal semantics/backend execution;
- Prime Exec for opening artifacts with qualified applications/providers;
- PHI/X-Ray for host/resource truth;
- Prime Core for typed system capability/action contracts;
- Oracle only through explicit authorized remote providers;
- Prime signed generation/update lifecycle.

## Shared architecture

The reusable Rust body is the default shared engine:
- `prime-files-core`
- `prime-files-models`
- `prime-files-services`
- `prime-files-store`

Desktop additionally consumes GPUI UI/pages/launcher components after Linux qualification.

Mobile reuses only platform-neutral engine/contracts. It gets a touch-native Prime Mobile UI and Android scoped-storage/provider adapters. Desktop shell hooks, Windows Explorer integration, global hotkeys, NTFS MFT service and unrestricted host paths are not transplanted into Mobile.

## Feature-retention rule

Every useful donor feature is either:
1. retained directly when portable;
2. adapted to a Prime-owned backend;
3. replaced by an existing Prime subsystem with equivalent or stronger behavior; or
4. explicitly marked unavailable on a platform with a truthful reason.

No feature is silently deleted merely because its original backend was Windows-specific.

## Platform adapters

Windows donor accelerators remain optional Windows providers:
- Explorer context menu / shell namespace integration;
- Shell thumbnails;
- MFT index service;
- ConPTY;
- Windows default-explorer hooks.

Prime/Linux replaces those with:
- freedesktop/XDG portals and MIME/application integration;
- filesystem/native thumbnail/preview providers;
- Prime Storage Intelligence + bounded filesystem watcher/index provider;
- Prime Terminal PTY backend;
- Prime Shell open/reveal/dialog contracts.

Prime Mobile replaces them with:
- Storage Access Framework / MediaStore / app-scoped storage providers where appropriate;
- document-provider and removable-storage grants;
- Prime Mobile activity/result surfaces;
- power/resource-aware indexing through PHI.

## Proof recovered 2026-12-20

On KRATOS Linux, donor default members built and their test suites passed before modification.

After the first portability patch, `cargo check --locked --workspace` passes on Linux for the complete workspace, including GPUI application/pages/launcher/indexer crates. The patch:
- moves archive/document/3D preview parsers out of the Windows-only dependency block;
- uses the existing standard filesystem search fallback correctly on non-Windows;
- keeps the NTFS table accelerator Windows-only while Linux falls through to the existing filesystem walk;
- makes the non-Windows clipboard error stub implement the standard error/display contract.

The native Linux ELF was then linked and launched in KRATOS's active XFCE/X11 session. GPUI reached first render/window/first frame using Vulkan on Intel UHD 630 and created a real 1280x780 Prime Files window.

The first run exposed an IPC endpoint-path assumption on Windows LOCALAPPDATA. The adaptation now uses the existing XDG-aware state directory on non-Windows, with owner-only directory/file permissions (0700/0600). Focused IPC tests pass. Runtime proof then returned success for authenticated ping, open /tmp and current-folder queries; current reported /tmp. This is mechanical Linux runtime and shell-handoff proof, not final owner visual or broad file-operation acceptance.

The portability patch was then rechecked after Mobile-specific separation: the complete Linux workspace still passes `cargo check --locked --workspace`, and `prime-files-services` retains all 95 native tests plus its trash round-trip integration. For Android ARM64, NDK r27c was installed on the external lab disk and `prime-files-models`, `prime-files-core` and `prime-files-services` all pass `cargo check --locked --target aarch64-linux-android`. Desktop `trash` is excluded on Android/iOS; direct trash operations fail closed until the Mobile scoped-storage provider owns deletion/recovery.

PF-4 then added the `prime-files-prime` typed authority-adapter crate. Eight adapter tests pass on KRATOS; the full Prime Files workspace remains green under `cargo check --locked --workspace`. The adapter crate also cross-checks for `aarch64-linux-android`. The Desktop app now probes Prime Core only when its socket exists, validates one host/generation across Storage/Hardware/Applications, carries that snapshot into all Explorer windows, and gates initial indexing using Prime Storage pressure. Standalone donor/Linux behavior remains available when Prime Core is absent.

## Qualification gates

PF-0 Donor/provenance freeze — COMPLETE.
PF-1 Shared Rust engine Linux compile/tests — COMPLETE.
PF-2 Full Linux workspace compile — COMPLETE.
PF-3 Linux runtime/window/first-frame + authenticated IPC/open-path handoff — MECHANICALLY PROVEN; visual/file-operation acceptance remains OPEN.
PF-4 Prime subsystem adapters — PARTIAL / MECHANICALLY PROVEN where authority exists:
- Prime Core/Storage/Hardware/Application contracts are bound through the exact pinned `prime-contracts` from Prime-OS main `46361654d15ddd9f7579a7b75eb6ad41b8e3f229`.
- Desktop uses HTTP/1.1 JSON over the production Core AF_UNIX contract with explicit `Prime-Interface-Accept: 1.0`, response-version enforcement, bounded responses and mixed host/generation rejection.
- Prime Files startup accepts one coherent Storage/Hardware/Applications snapshot and uses authoritative Prime Storage pressure to suppress expensive initial indexing when pressure is LOW, CRITICAL or UNKNOWN.
- Prime Exec is consumed only through the existing selected-application Shell launch contract; no raw-path execution bypass was invented.
- Prime Search remains unavailable because no owning runtime/repository exists yet; Prime Files keeps bounded local/subtree search.
- Prime Terminal remains unavailable because its repository is still roadmap-only with no qualified runtime/API.
- PHI remains unavailable because it has no qualified resource-policy runtime; storage-pressure gating is explicitly not labelled PHI.
- arbitrary file open-with remains unavailable because current Prime Core exposes application listing/launch but no file-to-application routing contract.
PF-5 Desktop open/save/reveal/thumbnail/drag-drop/provider acceptance — OPEN.
PF-6 Android shared lower-layer ARM64 compile — COMPLETE; scoped-storage/provider adapter — OPEN.
PF-7 Mobile touch UI + provider/file-operation acceptance — OPEN.
PF-8 rollback/recovery/security/resource-pressure tests — OPEN.
PF-9 stable Prime Desktop/Mobile release integration — OPEN.

Prime Mobile physical boot gates remain independent. Prime Files must not become a prerequisite for MOB-2/MOB-3.
