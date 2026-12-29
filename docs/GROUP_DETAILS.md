# Group and channel details

This is a read-only part of NET-09, F-02 and UI-08. Open a chat, then select its title. A wide window uses the existing right profile panel. With two chats side by side or insufficient room, the title opens a scrollable dialog for that pane. Escape, the close button and a backdrop click dismiss the dialog. Opening it leaves the saved profile layout alone.

The worker reads layer 233 chat, channel and community objects returned with `messages.getDialogs`. It matches the signed dialog ID including the peer kind. The presentation contains only enumerated facts and counts for this account. It carries no Telegram access hashes, raw restriction reasons, invite links or participant lists. It is absent from persistent view and session data.

- A complete record may show the group type, member or subscriber count, content protection, role, explicit administrator actions, personal restrictions and default restrictions. A timed restriction includes Telegram's expiry time in UTC. The panel labels the information as a snapshot.
- Missing or negative counts stay unknown. An owner flag alone supplies no list of grants. An administrator's absence of a particular flag supplies no permission claim. Group defaults and account-specific bans are separate sections, with no attempt to derive effective rights. Community membership is never inferred from absence of a left flag.
- Minimal, contradictory and unsupported records do not establish a role. Forbidden and restricted records, departed members, deactivated groups and migrated groups have separate fallback messages. Protected or unavailable groups supply no message preview through the group projection.
- This code does not authorize actions. Telegram remains authoritative. There is no new RPC, member lookup, administrative action or automatic refresh request. Access to topics, moderation and live service verification remain open.

Reference points in MawGram at the pinned source revision include `data/data_session.cpp` in `Session::processChat`, the `amIn` checks in `data/data_chat.h` and `data/data_channel.h`, and the profile status display in `info/profile/info_profile_status_label.cpp`.

Offline checks use synthetic TL and egui fixtures. They do not establish live Telegram or target-device acceptance.

```sh
cargo test --locked -p oblique-telegram account::tests::paging::groups
cargo test --locked -p oblique --features lab chats::details::tests
```
