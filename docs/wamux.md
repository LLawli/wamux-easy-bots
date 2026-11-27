# What wamux-easy-bots expects from wamux

wamux-easy-bots talks to the wamux daemon over its gRPC Unix socket and reads
only the typed fields of the contract. Some behavior is developed against a
wamux release that fixes the gaps below; until that release, the listed
feature is incomplete.

| Needed for | wamux gap | Status |
|---|---|---|
| "Answer only when mentioned or replied to" in groups | `InboundMessage.mentions` and `quote` were only filled for text messages | Fixed in wamux v0.2.2 (LLawli/wamux#217): every message type carries them. Requires wamux >= 0.2.2. This project reads `mentions` and `quote` and never decodes `raw_message` for them. |
| Releasing a contact's presence when no bot needs it | No `UnsubscribePresence` RPC, although the library has `unsubscribe` ([LLawli/wamux#271](https://github.com/LLawli/wamux/issues/271)) | Open. This project calls `UnsubscribePresence` when the last bot drops a contact. |
| `delete-message` of someone else's message in a group | `DeleteMessage` always deletes as the sender, never as a group admin ([LLawli/wamux#276](https://github.com/LLawli/wamux/issues/276)) | Open. This project refuses it with that reason (`ADMIN_REVOKE` in `src/runtime/live.rs`); the request it would send already names the original sender. |
| Stickers with sound (`sticker` keeping a video's audio or a recorded clip) | `SendMedia` has no way to attach the clip, and a received sound sticker does not say it has one; the library also needs oxidezap/whatsapp-rust#2110 ([LLawli/wamux#278](https://github.com/LLawli/wamux/issues/278), with a contract proposal that only adds fields) | Open. Stickers are sent without sound; `src/sticker.rs` (`Sticker`) is where the clip goes. |
| A bot knowing its own number (mentions, opening votes on its polls) | `ListAccounts` leaves every account's `jid` unset ([LLawli/wamux#274](https://github.com/LLawli/wamux/issues/274)) | Open. This project asks `GetAccountStatus` for an account whose listing has no jid. |

When a fix ships, record the minimum wamux version here and in the README.
Check claims about wamux against the latest release, not a local checkout.
