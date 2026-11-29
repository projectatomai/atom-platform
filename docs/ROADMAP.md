# Contribution milestones

## 1. Mobile: boot a small, reviewable system

1. Run the Cuttlefish host preflight on an owned 64-bit Linux/KVM build machine.
   Confirm storage, RAM, architecture and safe test isolation before syncing.
2. Pin a reproducible AOSP manifest. Build the device overlay and run offline
   setup with no required account. Check package inventory, boot, local storage,
   accessibility, safe reset and shutdown, and absence of proprietary sign-in
   packages. Capture the exact source revision and test evidence.
3. Test resizable UI and multiple display states before committing to a phone
   board. A physical foldable also needs board support, graphics and hinge
   interfaces, power and thermal validation, verified boot, signed updates,
   recovery, and device compatibility testing. No device flashing yet.

## 2. Identity: one Glimmer account, app boundaries

Run an organization-operated identity service using maintained open-source
implementations of OIDC and WebAuthn, not custom password or token cryptography.
Use a stable internal user ID, per-app scopes, short sessions and explicit
consent when linking an existing account. Treat migration of identity and
private data as separate opt-in steps. Require a tested recovery path before
a legacy login can be removed. Keep private journals local unless the user
explicitly chooses private sync with an appropriate privacy design. Keep finance,
journals, drafts and public profiles separate; this prototype holds none of them.

## 3. Sync: prove fidelity before a cutover

Start with fictional data and a disposable first-party-hosted lab. Test two
devices editing offline, recovery after a lost response, concurrent changes,
tombstones, deletion and export, restore from backup, and account isolation.
Use the currently authorized Apple client to export private iCloud data into a
reviewable import. Never treat a shared email address as ownership proof.
Reconcile quantities and attachment checksums, require rollback without losing
new changes, and keep existing Apple login and iCloud in place until a verified
migration release has succeeded. See the [cutover design](../platform/sync/MIGRATION.md).

## 4. Linux apps: direct downloads

Prioritize the public Glimmer Library and a small signed package after Linux
UI testing. Then implement first-party sign-in, app-scoped sync and verified
links into OpenTalon; port other apps one useful workflow at a time. Test
keyboard and assistive-technology interaction and offer release signatures,
checksums, an update channel, and a guided rollback. Do not use a marketplace
as the distribution dependency.
