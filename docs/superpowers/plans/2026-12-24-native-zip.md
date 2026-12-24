# Native ZIP Implementation Plan
Goal: Create interoperable Deflate ZIP from selected files/folders.
Architecture: pure writer/selection planner + existing staged no-replace publication and native background menu integration.
Spec: docs/superpowers/specs/2026-12-24-native-zip-design.md
1. Write focused tests for Deflate roundtrip, nested/empty directories, cancellation, invalid selection and links. Run a small isolated crate against the exact source module (no GPUI build).
2. Add writer, existing name/metadata validator, bounded chunk processing and cancellation, actual input-byte progress. Verify exact tests.
3. Wire menu command and existing file operation batch, four locale tables. Add integration tests for no-clobber/publish/cleanup, CI native both platforms deferred.
4. Compare same corpus with 7-Zip when compute available; no unsupported performance claims.
