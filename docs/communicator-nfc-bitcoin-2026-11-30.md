# Communicator NFC Bitcoin payments

Revision: 2026-11-30. Concept requirement, not a shipping feature.

## Scope

Tap two ATOM Communicators together to send Bitcoin from one person to the other. That is the whole feature.

- Communicator to Communicator only. A Communicator refuses NFC payment sessions with anything else: other phones, payment terminals, cards, tags, stickers and readers.
- No tap-to-pay at stores, no card emulation, no reading payment requests from tags.
- Bitcoin only, through the Glimmer OS wallet. Non-custodial: keys never leave the person's own devices, and never go over NFC. Wallet backup and recovery: see wallet-recovery-2026-12-01.md.
- People send; the device never spends on its own. Every payment needs the sender's review and a fresh biometric confirmation bound to that exact payment.

## How a tap works

1. The receiver opens Receive, enters an amount (or leaves it open) and holds the phone out.
2. The sender opens Send and taps the two Communicators back to back.
3. Over NFC the receiver's Communicator hands over a signed payment request: a fresh Lightning invoice and an on-chain fallback address, the amount, the receiver's display name, a one-time nonce and a short expiry.
4. The sender reviews the amount in bitcoin and their local currency, the receiver's name, the network fee and the rail (Lightning or on-chain).
5. The sender confirms with fingerprint or face. The authorization covers that amount, that destination and that nonce only.
6. The wallet pays over the network. Both screens show the result, and both devices keep a receipt.

NFC carries only the request, plus a receipt when the network is down (below). It never carries keys or seed phrases.

## Only Communicators can pair

- Each Communicator has a key pair in its secure element, with an ATOM device certificate issued at manufacture.
- At the start of every tap, both devices prove they hold a valid ATOM certificate and run a fresh key exchange, so the session is mutually authenticated and encrypted.
- Anything that can't present a valid Communicator certificate is refused before any payment data moves.
- Revoked or reported-stolen devices are refused when the certificate status can be checked; the wallet still requires biometric confirmation either way.

## Rails

- Lightning first: in-person payments settle in seconds with low fees.
- On-chain fallback for larger amounts or when either side has no Lightning channel. The receiver sees "Waiting for confirmation" until it confirms, and a suggested confirmation count based on the amount.
- No network on either side: the sender can sign an on-chain transaction and pass it over NFC for the receiver to broadcast later. The receiver is clearly warned it isn't settled and can be double-spent until it confirms. Lightning needs a network and isn't offered offline.

## Safety

- Both screens must be unlocked with the wallet open. A tap in a pocket or bag does nothing.
- Requests expire after about 60 seconds and each nonce works once, so a captured request can't be replayed.
- The amount shows on both screens before the sender confirms.
- Optional per-tap and per-day limits; amounts above the limit need a second confirmation.
- NFC range is a few centimeters, and the session is encrypted end to end anyway.
- No payment history leaves the devices unless the person exports it.

## Hardware

- NFC controller with ISO 18092 peer-to-peer (NFC-DEP) or ISO 14443 card-emulation/reader pairing, used only between Communicators.
- Antenna centered on the back panel so two Communicators line up back to back. Validate through the rugged enclosure and the battery door.
- Secure element holds the device certificate key and the wallet keys.
- Haptic and sound confirmation on both devices when the tap connects and when payment completes.

## Not included

Store or terminal payments, card emulation, other cryptocurrencies, custodial balances, payments to non-Communicator devices, and any automatic or agent-initiated spending.

## Tests before any claim

- Tap reliability through the enclosure, with and without cases, at different angles.
- Refusal of every non-Communicator: Android and iPhone NFC, terminals, cards and tags.
- Replay, relay and man-in-the-middle attempts against the session and the request.
- Lightning and on-chain success, failure and timeout handling. Offline on-chain handoff, then broadcast later.
- Biometric binding: changing the amount or destination after confirmation must fail.
- Legal review per country for a non-custodial wallet with device-to-device transfer.
