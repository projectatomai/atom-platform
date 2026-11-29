# Project ATOM Mobile: AOSP starter

Begin with the Android Open Source Project (AOSP), which already includes the Linux kernel integration, Android app runtime, local users, Settings, and hardware interfaces. Use an additive Project ATOM device product rather than a new kernel fork or a modified commercial phone image. Keep upstream security changes easy to merge. No Google Mobile Services, Play Store, Apple sign-in, iCloud, or mandatory network account is added by this product. It is not a claim that all upstream open-source Google components or network defaults have been audited.

## Milestone 0: boot the virtual phone

1. Use a 64-bit **Linux x86_64** build host with hardware virtualization, working `/dev/kvm` for Cuttlefish, **64 GB RAM**, and **400 GB free disk** for source and build output. Use a supported Ubuntu setup or compatible host as documented. Do not try to run the full source build on macOS. Set up Repo, build prerequisites, and Cuttlefish host packages using the official requirements and getting-started guides below. The existing Mac can edit the scaffold and reach a Linux lab host; no new host is provisioned by this kit.
2. On the approved Linux host, create a dedicated empty, non-production workspace. Run the commands below as an ordinary user. The first sync/build is large and may take hours. The official discovery branch is `android-latest-release` (documentation identified Android 17 on November 29, 2026). Record its exact revisions before building; store the independent Project ATOM commit and host package versions alongside it. Changes to the project are an overlay, not changes to the upstream Android checkout.

```sh
repo init --partial-clone -b android-latest-release \
  -u https://android.googlesource.com/platform/manifest
repo sync -c -j8
mkdir -p build-evidence
repo manifest -r -o build-evidence/upstream-manifest.xml

# Set to this kit's real absolute path before use.
kit=/absolute/path/to/atom-aosp-starter
bash "$kit/scripts/install-product.sh" "$PWD"
source build/envsetup.sh
lunch atom_cf_x86_64_phone-aosp_current-userdebug
m
```

If Cuttlefish's product registration, file path, or release configuration changes on a later sync, inspect the checked-out product definitions and adjust this kit against that release. Do not silently substitute another system image. Use the baseline `aosp_cf_x86_64_only_phone-aosp_current-userdebug` on the same pinned manifest if diagnosing an upstream failure. For repeated builds use a manifest-based source mirror or pinned revisions, not the rolling alias by itself.

3. In the same shell and working tree, follow the official Cuttlefish launch procedure for a local build. Do not expose debug ADB or the VM's control page beyond the lab host.

```sh
launch_cvd --daemon
adb devices -l
# Set serial to the specific local Cuttlefish endpoint shown above.
python3 "$kit/scripts/check-image.py" --serial 127.0.0.1:6520
stop_cvd
```

If using prebuilt artifacts for a control test, use the matching host package and device image from **the same** Android CI build ID. A stock image is not proof that the ATOM overlay works.

## Acceptance checks after first boot

- **Fresh offline start:** Fresh virtual-device data; disconnect guest internet egress without disturbing local operator access. Reach Home without account creation, Wi-Fi, or mobile data. Reboot, unlock, open Settings, and verify lock settings and a local-only sample app still work. Repeat after a device reset in the emulator. This is a manual test, not a provisioning flag forced by the overlay.
- **Security basics:** The audit checks boot, product identity, SELinux Enforcing, Settings and System UI, and named provider-package absence. It is not a comprehensive privacy audit. Also inspect outbound DNS and connections during fresh offline and connected setup, captive portal and time synchronization, crash reporting, update defaults and background app activity. Configure first-party alternatives or document each dependency before a public claim. Never weaken OS encryption, screen lock, permission checks, APK verification, or sandboxing to bypass an account screen.
- **Account boundary:** Device provisioning works offline and a local device owner is not a Glimmer identity. First-party apps can opt into the same Glimmer account when online. Do not bundle a placeholder sign-in, hardware bypass, shared secret or cloud sync change. Preserve existing app data, Apple sign-in, and iCloud sync until the separately tested migration cutover.
- **Evidence:** Record base manifest, overlay commit, build logs, host tool versions, image checksums, first-boot video, package audit, and offline test results. This `userdebug` image is only for the emulator lab, never a consumer update or physical flashing guide. A shipping `user` build needs independent review, protected device/OTA keys, Android Verified Boot, rollback protection, a patch cadence and testing for every device model.

## Milestone 1: user-friendly foldable behavior

After the phone baseline works, exercise Cuttlefish's multi-display mode and the foldable target provided by the pinned checkout. Multi-display alone does not emulate a hinge, posture, or physical hardware. Test two full-size displays with app state retained as spaces change; include single-screen mode, different postures, two app tasks side by side, screen reader focus, keyboard, touch targets and font scaling. Adopt existing Android window/layout APIs before changing core system behavior.

## Milestone 2: physical hardware

Choose a supported development board or device with a documented board support package and shareable firmware/driver terms. Prove display and hinge sensors, touch, power and suspend, modem and emergency calling, audio, camera, storage encryption, recovery, signed updates, and compatibility with CTS/VTS and suitable hardware test fixtures. Treat proprietary modem/vendor firmware or externally dependent apps as explicit exceptions to investigate, not as functionality guaranteed by AOSP. Keep a verified recovery and return-to-baseline path. Do not install this Cuttlefish product on a real device.

## What was tested here

`bash -n scripts/install-product.sh` and `PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s tests -v`: **12 passing checks** for overlay registration in a Make fixture, opt-in non-overwriting staging, and simulated ADB audit failures. No source sync, Android OS build, runtime test, phone flashing, deployed account service, or cloud spend was performed.

## Primary references

- [AOSP requirements and current release branch](https://source.android.com/docs/setup/start/requirements)
- [AOSP source and initial build workflow](https://source.android.com/docs/setup/start)
- [AOSP Cuttlefish phone product registration](https://android.googlesource.com/device/google/cuttlefish/%2B/master/AndroidProducts.mk)
- [Cuttlefish launch and local test setup](https://source.android.com/docs/devices/cuttlefish/get-started)
- [Cuttlefish multi-display](https://source.android.com/docs/devices/cuttlefish/multi-display)
- [Android Verified Boot](https://source.android.com/docs/security/features/verifiedboot)
- [Android Compatibility Test Suite](https://source.android.com/docs/compatibility/cts)

New scaffold source files carry Apache-2.0 identifiers. Upstream Android and vendor components retain their separate licenses and notices.
