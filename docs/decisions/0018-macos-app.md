# 18. The macOS app: a disk image, signed outside the App Store

Date: 2026-12-25. Status: accepted.

**Decision.** `scripts/package-macos.sh` builds `Timora.app` for Apple Silicon and Intel and
puts it into a disk image. It is signed with a Developer ID certificate, and Apple checks it
(notarization) before other people get it. How to do it is in [releasing](../releasing.md).

**Why not the App Store.** Its apps run in a sandbox, where opening any folder and
connecting to any server need extra work, and each version waits for a review.

**Why a script of our own.** It uses only tools that come with macOS and Xcode, and is short
enough to read. `cargo-bundle` and the like do not sign and check in the way needed here, so
the script would stay.

**The identifier `io.github.frowingo.timora` must not change.** macOS ties the permissions a
user gave to it and to the signature, among them the one for passwords in the keychain.
This is also why a signed app stops asking for them, while each `cargo run` after a change
looks like another app. The same holds for the Apple team that signs.

**Data.** The app and `cargo run` use the same connections, tabs and keychain items.

**No entitlements.** The hardened runtime needs none, because Timora loads no foreign code
and creates none.

**Not included.** Updating itself, and opening files with Timora from Finder. Changing the
Dock icon with the theme stays open, see the [design](../design/README.md).

**Revisit when** there are regular releases, for updates.
