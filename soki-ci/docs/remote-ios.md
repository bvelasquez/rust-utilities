# Remote iOS deploys (TestFlight / App Store) from a Linux beast

The mobile Fastlane lanes assume macOS: Xcode, the **Apple Distribution**
identity, CocoaPods, and Ruby 3.1. soki-ci runs on the Linux workstation
(`beastPC`), which builds web/Firebase targets locally but hands iOS release
work to the Mac the same way `rn-test-devices` hands device installs to it.

## Pieces

| Piece | Where | Role |
|-------|-------|------|
| `~/bin/rni` | beast | rsync a repo to the Mac, install JS deps + pods, build/install RN dev builds |
| `~/bin/mac-testflight` | beast | sync + deps + unlock signing keychain + run a Fastlane lane on the Mac |
| `~/bin/rn-deploy` | beast | per-app/device RN dev installs (unchanged) |
| `rn-signing.keychain-db` | Mac | unlockable keychain containing Apple Development **and** Apple Distribution identities |
| `~/.config/rn-metro/appstore.env` | Mac | central App Store Connect / Fastlane settings |

All Mac work is serialized through `~/.config/rn-metro/.deploy.lock`, so an
iOS release, a dev-device install, and a sync cannot run concurrently on the
shared Mac.

## How `mac-testflight` works

```text
flock .deploy.lock
  -> ssh macbook (reachability check)
  -> rni sync <repo>      # beast -> macbook:~/rn-build/<repo>
  -> rni deps <repo>      # pnpm/npm install + pod install on the Mac
  -> unlock rn-signing.keychain-db + add it to codesign's search list
  -> run the app's lane in ~/rn-build/<repo>
```

Usage:

```bash
mac-testflight <app> [lane] [--skip-deps] [--no-sync]

# apps
simple-food-track   simple-workout   mighty45-client   SimpleLog3

# lanes
testflight          # default: pnpm mobile:testflight / npm run deploy:ios
appstore-release    # appstore_release lane
check               # fast preflight: SSH, keychain, Xcode, workspace, ASC env
```

`check` is safe to run any time and does **not** upload:

```bash
mac-testflight simple-workout check
```

## Why the keychain step exists

macOS gives each SSH login its own `SecuritySession`. The login keychain then
reports *"User interaction is not allowed"* and `codesign` fails with
`errSecInternalComponent`. The one-time `~/rn-build/bin/setup-signing.sh` on the
Mac (run once from a GUI Terminal) exports the signing identities into a
dedicated keychain with a random password stored at
`~/rn-build/.rn-signing.pass`. `mac-testflight` unlocks that keychain and puts
it first in the search list for the duration of the lane.

## One-time Mac setup

1. From the Mac's **Terminal (GUI)**, run:

   ```bash
   ~/rn-build/bin/setup-signing.sh
   ```

   This creates `~/Library/Keychains/rn-signing.keychain-db` containing the
   Apple Distribution identity. (It already exists on `macbook`.)

2. Put the App Store Connect issuer ID in `~/.config/rn-metro/appstore.env` on
   the Mac:

   ```bash
   APP_STORE_CONNECT_ISSUER_ID=xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx
   ```

   The `.p8` key path and key ID are auto-discovered from
   `~/.appstoreconnect/private_keys/`. Each project's own `fastlane/.env`, if
   present, is still sourced by the project and can override these.

3. Verify:

   ```bash
   ~/bin/mac-testflight simple-workout check
   ```

## soki-ci config

The live Linux config (`~/.config/soki-ci/projects.yaml`) points the iOS release
targets at the helper instead of running a macOS-only script on beast:

```yaml
targets:
  testflight:
    label: iOS TestFlight (via Mac)
    runner:
      kind: shell
      command: ["bash", "-lc", "/home/barry-velasquez/bin/mac-testflight simple-workout testflight"]
  appstore-release:
    label: iOS App Store release (via Mac)
    runner:
      kind: shell
      command: ["bash", "-lc", "/home/barry-velasquez/bin/mac-testflight simple-workout appstore-release"]
```

Then it shows up as a normal soki-ci job (web UI, TUI, `deploy run`) and streams
the Mac's Fastlane output live:

```bash
soki-ci deploy run -p simple-workout -t testflight --yes --json --wait
```

## Sync safety

`rni sync` uses `rsync --delete`, so Mac-owned state is explicitly excluded and
therefore never deleted: `**/fastlane/.env`, `**/.xcode.env.local`,
`**/ios/Pods/`, `**/ios/Podfile.lock`, `*.p8` / `*.p12` / `*.mobileprovision`,
and Fastlane report/test output. Codes are synced beast → Mac; secrets and pod
state stay on the Mac.

## Notes / limits

- The Mac must be awake and reachable over SSH (`ssh macbook true`). On
  `macbook`, sleep is already disabled (`pmset sleep 0`).
- Android Fastlane targets (`mobile:android:*`) are still configured as local
  npm scripts and remain macOS-assumed; extend `mac-testflight` with the
  corresponding lanes if you want those driven remotely too.
- `mac-testflight` lives in `~/bin` next to `rni`/`rn-deploy` (the repo does not
  manage `~/bin`). Keep the two in sync if you change the helper.
