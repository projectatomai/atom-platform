# Wallet recovery: never lose your Bitcoin wallet

Revision: 2026-12-01. Product requirement for every ATOM device that keeps the
Glimmer OS Bitcoin wallet: the Communicator (phone), the Desktop (computer) and
the Watch. Prototype in [platform/wallet](../platform/wallet/).

## Requirement

1. A person can lose any ATOM device, or all of them, and always get their
   wallet back.
2. Non-custodial. We never hold the words, the keys, or anything that could
   move coins, and no recovery ever needs us. This keeps us out of money
   transmission: we make the device and the software, the person holds the money.
3. One thing to keep, set up once: the 12-word recovery phrase. After setup the
   person never has to think about it again.

## What the person keeps

A standard BIP-39 12-word recovery phrase. Twelve words is the shortest
standard phrase, and because it is standard it loads into any Bitcoin wallet
app (Sparrow, Electrum, BlueWallet, hardware wallets) as well as any ATOM
device. Addresses use native SegWit (BIP-84, `m/84'/0'/0'`), the default in
those apps, so the same balance shows up. Nothing else to remember: no wallet
ID, no extra password, no account.

## First setup (shown once, on the first device)

1. The device makes the wallet and shows the 12 words in order, with: "These 12
   words are your Bitcoin wallet. Anyone with them can spend it, and they bring
   it back if you lose every device."
2. Write them down or take a photo. Photos are fine, with a warning: phone
   photos often copy themselves to cloud photo libraries, so keep the photo out
   of cloud sync or use paper.
3. Tap "I saved them". The device asks for three random words (for example
   words 2, 7 and 11). Wrong answers go back to the words; there is no skip.
4. Done. The wallet opens, and the person continues with setup. Nothing about
   the words comes up again unless they ask.

The words can be shown again later in Settings > Wallet, behind a fresh
fingerprint or face check, in case the paper or photo is lost while a device is
still around.

## Every device keeps the wallet

- Each ATOM device the person adds (Communicator, Desktop, Watch) keeps the
  wallet in its secure element.
- A new device gets the wallet only when the person approves it on a device that
  already has it, with a fresh biometric check. The wallet travels encrypted to
  the new device's hardware key and never in readable form, and never through
  our servers in a form we can read.
- So losing one device needs nothing: the others still have it. The words are
  the backstop when every device is gone.
- With only one device, the wallet suggests adding another ATOM device.

## Get my wallet back (guided recovery)

On a new or reset ATOM device, "Get my wallet back" offers:

- **I still have another ATOM device**: approve on that device. Nothing to type.
- **I lost all my devices**: type the 12 words. The device catches typos,
  swapped or missing words before restoring, then shows the balance.
- The words also work in any other Bitcoin wallet app, so the wallet survives
  even if ATOM and Glimmer disappear.

After a recovery, the person can mark lost devices as lost. A lost device still
needs its owner's biometrics to open the wallet. If they worry someone could
also have their words, the wallet offers to move everything to a fresh wallet
with new words (same setup flow).

## Design choices

- **Chosen:** one standard 12-word phrase plus a copy on each of the person's
  devices. Simplest for people, works with every wallet app and with Lightning,
  and never involves us.
- **Not chosen for launch:** multisig (2-of-3 keys across devices), split
  backups across guardians or a locked cloud backup. Each adds more things to
  keep track of and is harder to restore in other apps. A multisig savings
  vault can be an optional add-on later.

## Tests before any claim

- Prototype (runs today, `./check.sh`): official BIP-39 test vectors, typo and
  word-swap detection, the shown-once and three-word check flow, approval
  required to add a device, and restoring after losing every combination of
  Communicator, Desktop and Watch.
- Before launch: restore an ATOM-made phrase in Sparrow and at least one
  hardware wallet and see the same addresses; secure-element storage and
  biometric gating on each device; device-to-device transfer review; usability
  testing of the setup flow with first-time Bitcoin users.
