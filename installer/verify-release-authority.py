#!/usr/bin/env python3
"""Source-only release authority regression; does not contact a release server."""
from pathlib import Path
import re
root = Path(__file__).resolve().parents[1]
own = "jaydumisuni/Prime-Files"
paths = [
    "Cargo.toml", "README.md", "README.pt-BR.md",
    "crates/prime-files-core/src/config/settings.rs",
    "crates/prime-files-pages/src/updater.rs",
    "installer/prime-files.iss",
    "integrations/listary/Listary.FileAppPlugin.PrimeFiles/ListaryPluginManifest.json",
]
for path in paths:
    txt = (root / path).read_text()
    assert own in txt, f"{path}: no owner-controlled release/project URL"
    # README credits are allowed; runtime or package metadata must not refer to donor URLs.
    if path not in ("README.md", "README.pt-BR.md"):
        assert "CakeDev4k/prime-files" not in txt, f"{path}: donor release authority"
updater = (root / paths[4]).read_text()
assert "VERIFIED_UPDATE_CHANNEL_AVAILABLE: bool = false" in updater
for fn in ("check_and_download", "run_installer"):
    body = re.search(r"fn " + fn + r"[^\n]+\{\n(.+?)(?:\n\})", updater, re.S).group(1)
    assert "if !VERIFIED_UPDATE_CHANNEL_AVAILABLE" in body
    assert body.index("if !VERIFIED_UPDATE_CHANNEL_AVAILABLE") < min([body.index(x) for x in ("fetch(", "Command::new(") if x in body])
workflow = (root / ".github/workflows/release.yml").read_text()
assert "workflow_dispatch:" in workflow
assert 'tags: ["v*"]' not in workflow
assert "action-gh-release" not in workflow
print("Prime Files release authority: 10 checks passed")
