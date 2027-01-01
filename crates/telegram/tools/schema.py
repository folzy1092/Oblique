"""Compare two owner-selected api.tl sources without downloading anything."""

import argparse
import re
from collections import Counter
from pathlib import Path

# Explicit consumers only. A generated binding with no consumer is not a feature.
ROUTES = {
    "auth.rs": """
        auth.sendCode auth.cancelCode auth.signIn auth.exportLoginToken auth.importLoginToken
        users.getUsers updates.getState updateLoginToken
    """,
    "wire.rs": "account.getPassword auth.checkPassword",
    "account.rs": """
        auth.logOut updates.getDifference updates.getChannelDifference
        updateNewMessage updateNewChannelMessage updateEditMessage updateEditChannelMessage
        updateDeleteMessages updateDeleteChannelMessages updateMessageID
        updateDialogPinned updatePinnedDialogs updateFolderPeers
    """,
    "calls.rs": """
        updatePhoneCall phoneCallRequested phoneCallWaiting phoneCallAccepted
        phoneCall phoneCallDiscarded phoneCallEmpty
    """,
    "chats.rs": """
        messages.getDialogs messages.getHistory messages.search messages.setTyping
        messages.readHistory channels.readHistory messages.sendMessage
    """,
    "documents.rs": "users.getFullUser upload.getFile",
    "forward.rs": "messages.forwardMessages",
    "global_search.rs": "messages.searchGlobal",
    "message_link.rs": "channels.exportMessageLink",
    "mute.rs": "updateNotifySettings",
    "notify_defaults.rs": "account.getNotifySettings",
    "mute_change.rs": "account.updateNotifySettings",
    "unread_change.rs": "messages.markDialogUnread",
    "account/chat_removal.rs": """
        messages.getChats channels.getChannels messages.deleteChatUser channels.leaveChannel
        messages.deleteHistory
    """,
    "account/message_delete.rs": """
        help.getConfig messages.deleteMessages channels.deleteMessages
    """,
    "contacts.rs": "contacts.getContacts",
    "profile.rs": "messages.getFullChat channels.getFullChannel updateUserStatus",
    "people_search.rs": "contacts.resolveUsername",
    "contact_edit.rs": "contacts.addContact contacts.deleteContacts",
    "peer_dialog.rs": "messages.getPeerDialogs",
    "folder_projection.rs": """
        messages.getDialogFilters updateDialogFilter updateDialogFilterOrder updateDialogFilters
    """,
    "group_create.rs": "messages.createChat",
    "channel_create.rs": "channels.createChannel",
    "group_invite.rs": "messages.addChatUser channels.inviteToChannel",
    "guest.rs": "auth.exportAuthorization auth.importAuthorization auth.exportedAuthorization",
    "actions.rs": """
        messages.getMessages channels.getMessages messages.editMessage
        messages.toggleDialogPin folders.editPeerFolders
    """,
}


def read(path):
    source = path.read_text(encoding="utf-8")
    layers = re.findall(r"^// LAYER (\d+)$", source, flags=re.M)
    if len(layers) != 1:
        raise ValueError("Expected exactly one layer declaration")
    symbols = {}
    for kind, section in zip(
        ("type", "rpc"), source.split("---functions---"), strict=True
    ):
        for line in section.splitlines():
            if not line or line.startswith("//"):
                continue
            match = re.fullmatch(
                r"([a-zA-Z][a-zA-Z0-9.]+)#([a-f0-9]+) .*?= (.+);", line
            )
            if not match:
                raise ValueError("Unrecognized TL declaration")
            name, identifier, result = match.groups()
            if name in symbols:
                raise ValueError("Duplicate constructor name")
            category = "update" if result == "Update" and kind == "type" else kind
            symbols[name] = category, identifier
    return int(layers[0]), symbols


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("legacy", type=Path)
    parser.add_argument("grammers", type=Path)
    parser.add_argument("--inventory", type=Path)
    args = parser.parse_args()
    layer, baseline = read(args.legacy)
    current, bindings = read(args.grammers)
    if layer != current or baseline != bindings:
        changes = sum(
            baseline.get(name) != bindings.get(name)
            for name in baseline.keys() | bindings.keys()
        )
        raise SystemExit(f"Layers {layer} vs {current}, {changes} differences")
    consumers = {
        name: module for module, symbols in ROUTES.items() for name in symbols.split()
    }
    if consumers.keys() - baseline.keys():
        raise SystemExit("Consumer refers to an unknown TL name")
    print(f"Layer {layer}: {dict(Counter(kind for kind, _ in baseline.values()))}")
    if args.inventory:
        lines = ["layer\tkind\tsymbol\tid\tconsumer"]
        for name, (kind, identifier) in sorted(baseline.items()):
            consumer = consumers.get(name, "binding only")
            lines.append(f"{layer}\t{kind}\t{name}\t{identifier}\t{consumer}")
        text = "\n".join(lines) + "\n"
        if not args.inventory.exists():
            with args.inventory.open("x", encoding="utf-8", newline="\n") as out:
                out.write(text)
        elif args.inventory.read_text(encoding="utf-8") != text:
            raise SystemExit("Existing inventory differs. Review before replacement.")


if __name__ == "__main__":
    main()
