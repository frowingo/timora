# Building the macOS app

`scripts/package-macos.sh` writes `Timora.app` and `Timora-<version>.dmg` to `target/macos`.
Why it works like this is in [decision 18](decisions/0018-macos-app.md).

## For your own Mac

1. Once: get the certificate. In Xcode, open Settings > Accounts, choose the team, then
   Manage Certificates > + > "Developer ID Application". Only the account holder can
   create one.
2. Run `scripts/package-macos.sh --native`. The first time, macOS asks whether `codesign` may
   use the key; choose Always Allow.
3. Open the disk image and drag Timora to Applications.

The first time the app reads a password that `cargo run` saved, macOS asks once for it. Choose
Always Allow. Versions signed with the same certificate do not ask again.

Without a certificate the script still works, but macOS sees each build as another app and
asks for the passwords again.

## For other people

Apple has to check the app, or macOS refuses to open it after a download.

1. Once: in [App Store Connect](https://appstoreconnect.apple.com/access/integrations/api),
   create a team key with the role Developer. Note the key ID and the issuer ID, and download the
   `.p8` file, which is possible only once.
2. Once: keep it in the keychain of the Mac, under the name the script uses:

   ```sh
   xcrun notarytool store-credentials timora \
     --key AuthKey_XXXX.p8 --key-id XXXX --issuer XXXX
   ```

3. Run `scripts/package-macos.sh --notarize`.

## On GitHub

The workflow "macOS app" does the same. It needs these secrets in the settings of the
repository, under Secrets and variables > Actions:

| Secret | What it is |
| --- | --- |
| `MACOS_CERTIFICATE` | The certificate with its key, exported from Keychain Access as `.p12`, then `base64 -i file.p12` |
| `MACOS_CERTIFICATE_PASSWORD` | The password chosen for the export |
| `NOTARY_KEY` | The text of the `.p8` file |
| `NOTARY_KEY_ID`, `NOTARY_ISSUER` | The two IDs from App Store Connect |

Never put any of them in the repository, a pull request or a chat.

To release: set `version` in `Cargo.toml` on the branch, merge it, then push a tag such as
`v0.1.0` on `master`. The workflow builds the app and makes a draft release with the disk
image. Try that one before publishing it.

Started by hand without the secrets, or by a pull request, the workflow builds an app without a
real signature. macOS opens a downloaded one only after System Settings > Privacy & Security >
Open Anyway.
