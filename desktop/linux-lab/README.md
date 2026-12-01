# Linux desktop boot lab
An x86-64 virtual prototype, built on Gojira. Linux launches a small Rust PID 1, which starts an unprivileged local session without a login screen, passwd/shadow files, shell, storage drives, or networking. The console is a boot proof, not the Glimmer desktop itself. Glimmer identity belongs inside the app, with device-bound authentication for sync, wallet or sensitive changes rather than a system-wide account.

The VM deliberately has no disk. This directory contains no installer. Next: put the real offline Glimmer interface in the session, verify hardware input/display and recovery in a VM, then make a separately tested USB boot image without touching Ubuntu. No implication of Galaxy Tab compatibility. Background builds and privileged updates use fixed services, not general passwordless administrator access.

## Lab ISO
`make-live.sh VERIFIED_KERNEL VERIFIED_INITRAMFS NEW_OUTPUT.iso` builds a GRUB hybrid ISO and a SHA-256 manifest. On Gojira the resulting ISO booted from a virtual USB in both BIOS and non-Secure-Boot UEFI. No real disk, USB or firmware settings were changed. The ISO still opens the Rust prompt, not the graphical Glimmer app; it is not a permanent installer. Verify current hashes before a physical test. Use an explicitly identified spare USB only; do not select an internal disk or change firmware settings as part of this lab.
