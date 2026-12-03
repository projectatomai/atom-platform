# Glimmer Media architecture — 2026-11-30

> **Rust first:** Rust is our programming language of choice for Glimmer and every other product. Every new part of this design is written in Rust; HTML/JS only where a browser needs it.
Status: local first slice verified; no production deployment. ATOM is hardware; Glimmer is software.

## Verified local slice · November 30, 2026

The [Linux Glimmer prototype](https://github.com/projectatomai/atom-platform/tree/main/linux/glimmer)
now has an opt-in Media mode with one search, Movies/TV/Music filters, a local
library and in-page playback. It runs on an ephemeral loopback port without
admin routes. Production ports and services were left as configured.

In a real Chrome session, a search found the licensed **Big Buck Bunny**
trailer. The first request imported its checksum-verified MP4 (HTTP 201).
A stale second tab submitted the same request (HTTP 200, `reused: true`).
Library playback advanced beyond 13 seconds after a seek. The first source
failed video decoding; the bundled asset was transcoded from the licensed
Ogg alternative and passed a full FFmpeg decode before browser playback.

Radarr, Sonarr, Lidarr and Seerr were observed running. The manager APIs
require authentication and no manager acquisition or library writes were
performed. This first slice imports a pinned authorized file directly and
only reuses assets in its isolated Glimmer library. TV and Music use the
same interface and have fixture coverage. Their live catalogs and playback
are still pending, as are authenticated manager adapters, account and rights
isolation across devices, persistent resume, offline downloads, goggles
playback, and native and production release.

The [action-first delivery evals](https://github.com/projectatomai/atom-platform/tree/main/platform/evals)
add six shared held-out cases for small, medium and large. The dataset audit
passed with 54 held-out cases. Training and model scoring have not run.

## Experience
Single discovery/search/request/library/player for movies, TV and music. No end-user downloader administration. Search metadata, add to library, play, download for offline use, resume across devices. Private personal media remains separate from shared catalog.

## Upstream evaluation
Evaluate Overseerr/Jellyseerr and maintained successors, Radarr, Sonarr, Lidarr, Prowlarr, SABnzbd, qBittorrent, Jellyfin and FFmpeg. Inventory upstream versions, security, licenses, dependencies and APIs. Fork only where necessary; preserve upstream notices and applicable licenses. Original project plans intended for CC0 dedication to extent rights permit; third-party code/data retain their own terms.

## Backend
Discovery -> entitlement/source authorization -> canonical media ID lookup -> existing authorized asset reuse or acquisition queue -> authorized torrent/Usenet/direct source adapter -> quarantine, integrity and format checks -> metadata and storage -> playback. Use public-domain, licensed, open or user-authorized content only. Deduplicate by canonical edition ID and content hash while preserving access controls. Separate requests, acquisition jobs, assets, editions, rights and playback progress. Retry, cancellation, quotas for infrastructure protection, audit, monitoring and backup. No automatic acquisition from unauthorized sources.

## Metadata
Evaluate TMDB, TVDB, MusicBrainz, Wikidata and permitted artwork sources; confirm terms, attribution, API limits and redistribution rights. Plex's use of a source does not establish permission for Glimmer.

## Playback
Native Linux player using evaluated Jellyfin/FFmpeg/mpv components, direct play preferred, adaptive transcode as needed, subtitles, audio tracks, accessibility, resume and offline files. ATOM Cinema Goggles are playback-only wireless clients; Communicator/Desktop hosts library, session and controls. Secure local Wi-Fi pairing, encrypted stream, HEVC/AV1 capability negotiation, reconnect and battery tests. No acquisition services on goggles.

## Delivery phases
1. Inventory upstream and licensing; select architecture and authorized test catalog.
2. Implement metadata search, requests and deduplication with access controls.
3. Integrate authorized acquisition adapters, validation, storage and monitoring.
4. Implement movie/TV/music playback, offline sync and goggles streaming.
5. Security, accessibility, load, failure recovery, rights and device testing.
6. Publish original plans and concept images on website and Glimmer; link GitHub. Stage and verify production deployment before release.

## Acceptance
One search/request UI; repeated authorized requests reuse existing assets; no unauthorized access across accounts; no exposed backend admin UI; playback and resume across devices; goggles play without downloader; documented upstream obligations; verified website and Glimmer publication. Supplier/device and service validation outstanding.
