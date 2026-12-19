---
name: pre-release-formats
description: When deciding whether to keep a reader or migration for a superseded CyberHand format.
metadata:
  type: feedback
  scope: CyberHand's own data formats before the first release
  status: active
  last_verified: 2026-12-19
---

**Why:** CyberHand has no published data format to preserve yet. Treating an older development build as a compatibility commitment can leave multiple sources for the same recording.

**Evidence:** On 2026-12-19 the user explicitly declined compatibility with earlier builds during the move to inline JSONL speech. See `b4b98e7` and `bac0ec9`.

**How to apply:** Keep a single current format and test its integrity and interrupted writes. Leave existing user files in place when retiring a reader.

**Recheck when:** The project publishes its first release or commits to supporting a specific earlier format.
