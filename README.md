# Project ATOM platform

An open-source starting point for an Android-derived mobile OS, first-party
Glimmer accounts and sync, and Linux apps. Nothing in this repository is a
production service, a device image, or a binary release.

| Workstream | What is here today | First integration test |
| --- | --- | --- |
| [ATOM Mobile](mobile/aosp/) | Cuttlefish product configuration, guarded installer, and first-boot checks | Build and boot on an owned Linux/KVM test machine, then get to the home screen offline without a vendor account. |
| [Glimmer accounts and sync](platform/sync/) | Local SQLite sync prototype and account/CloudKit migration design | Use a self-hosted test identity provider and two test devices; recover an account without Apple, resolve a conflicted edit, and prove data can be restored. |
| [Wallet recovery](platform/wallet/) | 12-word BIP-39 phrase, shown-once setup check, device copies and guided recovery | Restore after losing every combination of Communicator, Desktop and Watch; restore the same words in Sparrow. |
| [Linux Glimmer](linux/glimmer/) | Linux prototype for public Library guides and a loopback-only Media demo | Run the window on Linux, verify keyboard and screen-reader behavior, cache online, relaunch offline, then package a directly downloadable build. |

## Language: Rust first

Rust is our programming language of choice across all of our products, this one included. New apps, features, tools, services and firmware are written in Rust. Web pages may use HTML, CSS and JavaScript where a browser needs them, with Rust compiled to WebAssembly where it fits. Do not start new work in Swift or any other platform-only language.

Status: The Glimmer OS kernel, drivers and native interface are Rust. The remaining Python and shell tools, and the mobile code, are candidates to port to Rust.

## Product direction

- ATOM Mobile starts from the Android Open Source Project. Keep the Android basics,
  but do not bundle Google Play services, Google account setup or an Apple
  account flow. The phone reaches its home screen and works locally offline.
  Offer a single Glimmer account when a user chooses sync or another service
  that needs it, not to unlock basic device functions.
- Use one first-party account across the apps with separate app data scopes.
  Preserve local data, avoid MCP or outside account requirements, and keep an
  export/import route. AOSP upstream, open standards and self-hosted open-source
  components do not require a third-party runtime account.
- Keep Mac direct downloads and existing iPhone TestFlight access during the
  transition. Plan no new public app-marketplace releases. Existing listings
  and installs are unchanged; only consider retirement after export and
  replacement paths are proven.
- Keep the desktop Linux project distinct from the Android-derived mobile
  system. First Linux deliverable is an accessible public Glimmer reader;
  other app ports and full private capabilities follow.
- New source is open under Apache-2.0; dependencies and upstream files retain
  their own licenses. Do not commit real user data, credentials, private build
  artifacts, vendor blobs, or assets without redistribution rights.

See [contribution milestones](docs/ROADMAP.md).
