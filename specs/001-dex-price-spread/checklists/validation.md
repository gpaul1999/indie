# Validation Log: DEX Price Spread Monitor

| Date | Scenario | Where | Result |
|---|---|---|---|
| 2026-12-16 | Offline failure path (all RPC hosts refused) | cloud container | all venues `unavailable`, no crash, exit 0 |
| 2026-12-16 | V1–V3 (`--once` with live RPC) | user's local machine | user reported "everything looks fine"; per-row precision vs DEX UI (V2) not independently checked |
