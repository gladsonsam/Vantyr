# Vantyr

<!-- impeccable:product-schema 1 -->

## Platform

web

## Users

The current home-network work is for parents managing their own home. Existing
fleet and agent features remain part of the application.

## Product Purpose

Make home DNS blocking and UniFi network visibility usable from one Network
area. Parents connect UniFi and choose networks; clients join normal Wi-Fi.
Devices appear automatically, with categorized DNS activity and available
router traffic/application observations in one device hub. Person assignment is
optional. See ../docs/network-agentless-roadmap.md for the accepted scope.

## Capabilities and Constraints

UniFi-first integration with useful standalone DNS. No captive portal, RADIUS,
family client login, certificate installation, proxy app or manual device
assignment is required for the default experience. Parent administrators still
sign in. Existing experimental live effects must be safely recovered before
removing their controls or services.

Use maintained DNS/filtering and networking engines. Preserve normal Wi-Fi and
unrelated networks; show exact proposed router changes and verify their effect.
Only expose DPI/application/traffic facts actually available from the connected
controller. A hostname/address is not person proof; a DNS lookup is not proof of
a page visit; traffic classification is not decrypted HTTPS content. Mark
unsupported, ambiguous and stale observations honestly. Current capabilities and
deployment evidence remain in ../docs/network-continuation.md.

## Product Principles

- Keep normal screens concise; prefer clear controls and states to explanation.
- Keep internal credentials and identifiers out of parent setup.
- Preserve saved choices, renewal, removal and recovery across restarts.
- Retain the established app styling when extending its screens.
