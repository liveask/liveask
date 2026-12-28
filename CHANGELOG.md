# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## Unreleased

## [2.17.0] - 2026-12-28

### Added
* let subscribers recover their premium link by email [#139](https://github.com/liveask/liveask/issues/139)

### Changed
* simpler event mail with full links, plain-text version for all mails [#150](https://github.com/liveask/liveask/pull/150)
* update dependencies, fixing many known vulnerabilities [#143](https://github.com/liveask/liveask/pull/143)
* replace openssl with rustls [#144](https://github.com/liveask/liveask/pull/144)
* update `jsonwebtoken` and e2e npm packages, fixing known vulnerabilities [#151](https://github.com/liveask/liveask/pull/151)
* update AWS SDK, fixing known vulnerabilities [#153](https://github.com/liveask/liveask/pull/153)

## [2.16.3] - 2026-12-24

### Changed
* proper semver cargo version usage (fe and be) [#133](https://github.com/liveask/liveask/pull/133)

### Fixes
* security: no longer resolve subscriptions by email [#141](https://github.com/liveask/liveask/pull/141) (reported by Peter Wilfahrt, [@p-w](https://github.com/p-w))
* fix metrics spam caused by unknown urls

## [2.16.2] - 2026-07-10
## [2.16.1] - 2026-07-10

### Fixes
* fix CORS issues

## [2.16.0] - 2026-07-10

### Changed
* simplified codebase by switching from sessio cookies based auth to JWT for both (admin and password protection)
* stripe webhook hardening [#118](https://github.com/liveask/liveask/pull/118)
* hardening context url [#119](https://github.com/liveask/liveask/pull/119)
* keep passwords and PII out of tracing spans [#120](https://github.com/liveask/liveask/pull/120)
* refuse relaxed CORS in production [#121](https://github.com/liveask/liveask/pull/121)
* limit event desc length [#126](https://github.com/liveask/liveask/pull/126)

## [2.15.0] - 2026-07-08

### Changed
* add moderator url into stripe receipt

## [2.14.0] - 2026-04-10

### Changed
* add subscription support ([#106](https://github.com/liveask/liveask/pull/106))

## [2.13.1] - 2026-02-11

### Changed
* update survey link
 
## [2.13.0] - 2026-01-10

### Changed
* update footer and date
* dependency cleanups
* switch unittest runner to nextest
* emit prometheus metrics

## [2.12.0] - 2025-12-18

### Changed
* reset `copied` label in share popup after it got closed
* show spinner to indicate `create-event` is in progress

## [2.11.0] - 2025-11-23

### Changed
* uses ezli.me for link shortening now

## [2.10.0] - 2025-03-04

### Added
* tags can be managed now as a moderator and selected as a participant ([#90](https://github.com/liveask/liveask/pull/90))
* events can be color branded ([#91](https://github.com/liveask/liveask/pull/91))

## [2.9.5] - 2025-02-08

* added new posthog event `question-added`

## [2.9.4] - 2025-01-27

* new servey link
* small updates

## [2.9.3] - 2024-09-28

* "trusted by" on homepage
* preserve premium collapsed state in local storage ([#79](https://github.com/liveask/liveask/issues/79))

## [2.9.2] - 2024-09-19

### Changed
* do not warn on payment
* forward `order_type` into tracking

## [2.9.1] - 2024-09-15

### Added
* simple email validation ([#69](https://github.com/liveask/liveask/issues/69))
* allow sending question by pressing `CMD+Enter`

### Changed
* upgrade to yew `0.21`
* make premium upgrade implicitly free for admin

### Fixes
* exceptions calling across wasm-bindgen bridge do not break the entire FE anymore ([#74](https://github.com/liveask/liveask/issues/74))

## [2.9.0] - 2024-02-27

### Changed
* allow changing event title/desc in first 24h ([#65](https://github.com/liveask/liveask/issues/65))

## [2.8.0] - 2024-02-25

### Changed
* premium: moderators can set event context link ([#67](https://github.com/liveask/liveask/issues/67))

## [2.7.2] - 2024-02-15

### Changed
* remove wordcloud, value did not justify effort and can be manuall generated from export data
* allow promo codes for discounts
* add mod url as stripe checkout metadata
* allow tracking non-string data
* text explainer if moderator has `screening` enabled

### Fixes
* empty questions list if no screened question approved yet even though i have local questions i know are in the queue
* show my local unscreened questions if not other questions in event

## [2.7.1] - 2024-02-05

### Changed
* use stripe as payment processor to help premium customers in more countries to be able to upgrade
* send event age in seconds into tracking
* tracking `event-tag` to analyze tag usage
* do not show wordcloud when event has no questions

### Fixes
* ok button was still enabled after wrong password input

## [2.6.2] - 2024-01-26

### Added
* set safari theme color

## [2.6.1] - 2024-01-19

### Fixes
* fix safari animation issue (since `2.3.5`) due to wordcloud always updateing when like happened

### Changed
* use `serde_dynamo` for tags and contexts as a test (potentially rolling it out to everything at some point but certainly for new data added in the future)

## [2.6.0] - 2024-01-15

### Added
* add service status page & link
* admin-only: allow setting event context link (eg. to point to meetup page)
* premium: moderator can tag questions (*use case: multiple parts/talks/topics in an event - the moderator can change the tag during the event and new questions will be tagged with the currently active tag*)

### Changed
* show footer on event page

## [2.5.0] - 2023-11-07

### Added
* event password support ([PR #50](https://github.com/liveask/liveask/pull/50))

### Changed
* make dropbown/checkbox match round button design

## [2.4.3] - 2023-10-21

### Changed
* use aws ses for mail sending instead of mailjet

## [2.4.2] - 2023-10-15

### Changed
* add tracking event for survey open button
* fix text alignment of 'ask question'

## [2.4.1] - 2023-10-09

### Changed
* improved SEO via meta tag
* better readability of social icons
* less standard warnings to lower pressure on sentry

## [2.4.0] - 2023-10-08

### Changed
* do not use local non-worker yew agents for GlobalEvents and Websocket (prepare for yew `0.20` upgrade)
* autosize textareas for question text and event desc
* upgrade to yew `0.20`
* fix sharing on twitter

## [2.3.11] - 2023-10-03

### Changed
* added a survey feedback request button

### Fixes
* live event reload was broken in `2.3.10`

## [2.3.10] - 2023-10-03

### Changed
* rename x/twitter profile to @liveaskapp

## [2.3.9] - 2023-10-03

### Changed
* premium upgrade window improvements
* show if an event was deleted vs. never existed
* BE: fix event upgrade tracking
* FE: better free event timeout explanation and CTA

## [2.3.8] - 2023-09-28

### Changed
* BE: use posthog for some event tracking
* FE: remove [metrical](https://metrical.xyz)
* FE: fix most yew warnings about img tags missing alt text
* FE: easier debuggable paypal credentials
* FE: more social links in footer of home page

## [2.3.7] - 2023-09-15

### Fixes
* fix changed twitter/x link
* add producthunt and linkedin social links

## [2.3.6] - 2023-09-08

### Fixes
* fix worker caching issues via renaming

## [2.3.5] - 2023-09-08

### Fixes
* fix wordcloud not working due to dependency bug ([#31](https://github.com/liveask/liveask/pull/31))
* simplify going to the right event from paypal purchase receipt

### Changed
* backend: remove panic testing route
* backend: cleanup some todos around event validation
* backend: update, simplify and auto-format dependencies
* frontend: merge multiple bool flags into bitflag (optimization and clippy cleanup)
* frontend: clicking version leads to changelog

## [2.3.4] - 2023-08-22

### Changed
* backend: reduce sentry performance sampling in release builds
* backend: some common non-critical errors downgraded to warnings
* backend: cargo updates
* frontend: better messaging "your questions in review by host"

## [2.3.3] - 2023-08-04

### Changed
* aws sdk update
* cargo updates

## [2.3.2] - 2023-07-27

### Added
* highlight newly added question ([PR #28](https://github.com/liveask/liveask/pull/28))
* animation on question that changed like count ([PR #30](https://github.com/liveask/liveask/pull/30))

### Fixes
* use shared validation for `/addquestion` ([PR #29](https://github.com/liveask/liveask/pull/29))

## [2.3.0/2.3.1] - 2023-07-25

### Added
* premium feature: question screening/reviewing/whitelisting ([PR #26](https://github.com/liveask/liveask/pull/26))
* server side question validation (min/max length...)
* admin view exposes mod link in event view

### Fixes
* continuous re-renders due to data change detection in `question-age-timer`
* scrolling to newly added question was broken
* remove `/api/addevent` (see `2.2.1`)

## [2.2.1] - 2023-07-20

### Fixes
* minor style improvements

### Changed
* add duplicate route `/api/event/add` for `/api/addevent` (to deprecate)
