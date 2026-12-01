# ATOM products and Glimmer — consolidated requirements
Revision: 2026-11-30. All products are concepts in development, not available for purchase. ATOM is hardware; Glimmer is software; Project Atom is the movement. Every Project ATOM company is for-profit; no nonprofit, church or other tax-exempt structures. Latest decisions supersede conflicting prior proposals.

## ATOM Communicator
A rugged, battery-first handheld communicator with premium approximately 6.5–6.7-inch OLED, protective grippy matte black enclosure, white Atom symbol, physical camera and flashlight controls, dedicated flashlight, AI action button, fingerprint and face authentication, premium stereo speakers and microphones. Single physical nano-SIM, unlocked 5G/LTE, Wi-Fi and Bluetooth; no eSIM. Conventional carrier voice, SMS/MMS with green bubbles, simple contacts and call history. NFC Bitcoin payments between Communicators only (tap two Communicators to send Bitcoin; no other NFC devices, terminals or cards); see communicator-nfc-bitcoin-2026-11-30.md. No satellite dependency at launch. Replaceable battery, modular display/ports/buttons, standard Torx. Evaluate Linux ARM board, modem/IMS, antenna bands, carrier approvals, emergency calls, drop and battery testing.

## ATOM Desktop
A chunky rugged handheld gaming console and dockable general-purpose computer, not a laptop. Premium approximately 8-inch OLED, 144Hz VRR target, integrated controls, Hall-effect sticks, NVIDIA RTX 5090 mobile GPU with 24GB dedicated VRAM feasibility target; 128GB standard system memory (commercial rounding of requested 120GB), replaceable NVMe, single physical nano-SIM, unlocked 5G/LTE, Wi-Fi and Bluetooth. Large user-replaceable battery; evaluate 99Wh or larger subject to transport restrictions. Active cooling, safe grip temperatures, serviceable fans. Glimmer OS Linux with CUDA, Vulkan and Proton/Wine; native and compatible PC games and authorized retro ROMs. Evaluate OEM board availability, memory support, GPU power and thermal budgets, portable versus docked power, actual battery runtime, certification. Do not claim the GPU fits until prototyped.

## ATOM Desktop Dock
Included stable drop-in cradle, automatic charging and external HDMI display handoff without reboot, keyboard/mouse USB and Ethernet, replaceable connector, Torx. Power supply and connector must support validated console power needs; do not assume 100W USB-C is enough for maximum RTX 5090 performance. Test docking/undocking, HDMI bandwidth, thermal clearance and session continuity.

## ATOM Laptop
Future product; no approved final hardware specifications. Apply shared repairability and quality standards. RTX 5090 laptop proposal superseded by handheld console. Define use cases, form factor, platform, power and display before committing.

## ATOM Cinema Goggles
Wireless playback-only cinema glasses, premium dual micro-OLED, 4K per eye aspiration subject to optics and sourcing, adjustable fit, IPD/diopter, stereo, replaceable battery, no cameras or AI required. Communicator/Desktop handles library and controls; secure Wi-Fi video streaming, codec negotiation, reconnect and local offline playback. Prototype comfort, thermal safety, visual quality, latency and runtime.

## ATOM Wireless Projector
Compact decor-friendly wireless laser projector with soft neutral fabric/rounded enclosure, 4K aspiration, internal replaceable battery and wireless charging coaster. Movie-length 3–4 hour runtime target. Evaluate brightness, optical engine, battery size, heat, charging efficiency, laser safety and actual achievable size; prior tiny enclosure and high lumen figures are not validated. Wireless playback with local device controls.

## ATOM Bluetooth Controller
Simple matte black wireless gamepad, two remembered hosts and physical switch, Hall-effect sticks, D-pad, action buttons, triggers, USB-C and replaceable rechargeable battery. No cellular or screen. Test latency, switching, Linux compatibility, durability.

## Parts and distribution
Standard Torx, reversible assembly, independently serviceable modules, no artificial parts pairing, public repair manuals, free replacement batteries without mandatory trade-in; voluntary safe recycling. Communicator and Desktop sold at low prices exclusively via projectatom.ai and Glimmer, worldwide day-one target subject to legal and certification restrictions. Shared inventory/order/support backend, pricing, international battery shipping and funding validation.

## Glimmer OS and software
Linux foundation, native AMD/NVIDIA support as applicable; local small model and routed medium/large models, offline-first encrypted local storage and optional cloud sync, mandatory VPN with appropriate carrier emergency-service handling. Integrated OpenTalon tasks, Jotley transcription, Inkspring composer, Markdown knowledge library and simple browser. Private photos/videos with local, computer transfer or optional cloud storage; original quality export. Bitcoin-only wallet with explicit transaction review and fresh device-backed biometric authorization bound to exact payment; no autonomous spending. Never lose the wallet: Communicator, Desktop and Watch each keep the wallet; a standard 12-word recovery phrase is shown once at setup, written down or photographed and confirmed by re-entering three words; losing any or all devices never loses the wallet; non-custodial, we never hold keys or words; see wallet-recovery-2026-12-01.md. NFC is used only for Communicator-to-Communicator Bitcoin payments. Glimmer media unified discovery, authorized acquisition, deduplication and playback; see media architecture document. No proprietary messaging protocol. Biometric onboarding and recovery require security validation.

## ATOM Homes
A for-profit house company that prints low-cost homes. Houses are sold directly for Bitcoin, with ATOM Homes' own mortgage paid in Bitcoin. Land strategy: buy cheap land, not expensive property, and build affordable homes on it. Buyers can add optional cleaning and maintenance services at purchase. See atom-homes-2026-11-30.md.

## ATOM Services
A separate for-profit company for hiring vetted plumbers, electricians, HVAC technicians, servicemen and cleaners, controlled and operated by ATOM Services. Serves ATOM Homes owners first, then homes built from our house plans as they roll out nationwide. Delivers the ATOM Homes cleaning and maintenance add-ons. Strategy: undercut private-equity-owned home-service companies on price; no acquisitions. Paid in Bitcoin. See atom-services-2026-11-30.md.

## Hiring
Glimmer hires first come, first served: we take cover letters only, no resumes, and read every one in the order it arrives and interview in that order, and the first applicant who meets the role's requirements and passes the interview gets it. No strikes: when someone makes a mistake, we work with them to correct the behavior. See glimmer-hiring-2026-11-30.md.

## Research projects
Rocket Group: future authorized satellite connectivity and orbital debris capture; no Gen 1 satellite dependency. Water/soda delivery: reusable containers, collection and material recovery. Public archive: versioned snapshots, checksums, exclude private records and secrets; authorized torrent archive. Publish original plans under CC0 where rights permit; preserve third-party licenses.

## Delivery gates for every product
Requirements and user journeys -> supplier/BOM research -> industrial concept and CAD -> proof of feasibility -> engineering prototype -> design validation (reliability, safety, security, accessibility) -> production validation and certification -> fulfillment/repair/recycling readiness -> launch. Record measured performance and costs before public promises. Each product page requires individual original concept images labeled as concepts, specifications with confirmed versus target status, status and associated Glimmer document. No images or production deployment are included in this commit.
