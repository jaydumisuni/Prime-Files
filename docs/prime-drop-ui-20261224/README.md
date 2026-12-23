# Prime Drop: approved visual and interaction specification
Owner approval: Jay, 24 Dec 2026, 01:03 CAT. This is a design freeze, not a claim of an implemented or qualified feature.

## Appearance
- Compact 432 × 432 glass panel; Prime glass blades, configurable Prime colors, original cyan/purple Prime emblem inside a translucent droplet.
- Clicking the droplet toggles Prime Drop; it is gray when off. Keep the footer **Connect** label in both states (never "Offline"). No Prime Files label in the drop panel.
- Nearby device cards are directly selectable and have no per-device dropdowns or chevrons. Separate visibility dropdown beside Nearby devices: 30 seconds, 10 minutes, Always. This controls discovery availability, not the panel idle timer.
- Connect opens a small glass setup guide with AirDrop / Quick Share toggles and recognizable official glyphs; no side arrows. AirDrop shows iPhone Control Centre receiving settings. Quick Share shows **Receive** only, no Phone→PC or PC→Phone arrows, no visibility selector. These are phone-side instructions, not a claim of remote settings control.
- Actual Prime pictogram was recovered from Prime OS source asset prime-logo-64-small.png, SHA256 6bb89d1d3d37795a7872c466bbb913fa31f17be828aa55f7a5ea968a09487cab. The embedded Apple and Google guide icons are reference artwork from official support guides (see Sources); verify permission for product packaging before release.

## Interaction and lifecycle
- Floating, draggable, non-modal panel: user can continue browsing and interacting with Prime Files without a modal interruption. Moving the panel or navigating Prime Files is not termination. Clicking, selecting, scrolling or navigating anywhere in Prime Files must not dismiss the Drop panel, so the user can drag files directly into it. Owner confirmed at 01:10 CAT that this refers to interacting within Prime Files, not exiting the entire application. Active drag interactions must not trigger idle hide. Hide quietly after roughly 1–2 minutes without interaction (90 seconds is a reasonable initial value within Jay's specified range); re-open from the droplet/Prime Drop command. Closing/dismissing the visual panel is hide, not service termination.
- Discovery keep-on duration is independent of panel hiding. The selected file queue remains available across hide, reopen and navigation, until explicitly removed or machine reboot. Do not clear the selection on idle hide; a completed send must not trigger automatic repeated sending. Completed/ongoing transfer state is distinct from the transient selection queue; durable transfer recovery is an engineering feature independent of ephemeral queue retention.
- Drag files onto the send area or choose files. The normal panel shows a compact count; hover on the send area reveals full filenames and a small X per file (accessible click/focus equivalent), to remove from the selection, never delete the original file.
- Select the nearby recipient to send. Both the send-area indicator and selected recipient show circular progress with the percentage centered; no rectangular progress bar. Progress comes from actual transfer evidence, not a simulated animation. When waiting, no made-up percentage.
- An incoming transfer request appears as a compact separate glass popup with actual sender, filename/size and Accept / Decline. Only after acceptance show a small receiving card with percentage inside an advancing ring. A hidden main panel doesn't cancel active or accepted transfers and should not hide the incoming consent prompt.
- Leave full Prime Files UI redesign deferred until functional work is ready. The design can be reused on Windows, Linux and supported Prime OS/macOS where native integration is qualified. Native AirDrop/Quick Share transport remains separately unverified; example device labels and 64% are mockup data.

## Visual references
- on.svg / off.svg: main panel states.
- airdrop-guide.svg / quick-share-guide.svg: guide states.
- queue-hover.svg / visibility-timer.svg: file selection and discovery duration.
- sending.svg: outbound circular progress.
- incoming-and-receiving.svg: incoming consent then compact receiving notification (two sequential states shown on one artboard).
- Source SVGs are self-contained, mockups only; implementation must preserve the real product UI and use actual native transport/provider receipts.

## Sources
- Apple iPhone User Guide: https://support.apple.com/en-euro/guide/iphone/iphcd8b9f0af/ios
- Google Android Help: https://support.google.com/android/answer/9286773?hl=en

