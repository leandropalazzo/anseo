# Runbook: Run Credit adjustments and Stripe event replay (Story 65.3)

Six operator routes show and correct Run Credit balances, and show and replay
Stripe events. Request and response schemas are in
`crates/wire-schema/openapi.json`.

| Route | Purpose |
|---|---|
| `GET /v1/operator/credits/orgs` | Balances of all organizations |
| `GET /v1/operator/credits/orgs/{org_id}/ledger` | Ledger of one organization |
| `POST /v1/operator/credits/orgs/{org_id}/adjustments` | Add or remove credits |
| `GET /v1/operator/stripe/events` | Logged Stripe events |
| `GET /v1/operator/stripe/events/{event_id}` | One event with its history |
| `POST /v1/operator/stripe/events/{event_id}/replay` | Process an event again |

## Access

Every request needs two headers:

- `X-Anseo-API-Key`: the value of `ANSEO_OPERATOR_API_KEY`. Without a key the
  answer is 401, with any other key 403; both have an empty body.
- `X-Anseo-Operator-Actor`: the person making the request, at most 200 bytes.
  Without it the answer is `401 operator_actor_required`. The API records the
  value as given; the caller must fill it from a signed-in user.

Other refusals are `{"error": "<code>", "message": "<text>"}`. A failure inside
the database is `500 storage_error`; the cause is only in the server log.

## Amounts

Amounts are whole quarter-credits: 4 `qcr` are 1 credit. Each `*_qcr` integer
comes with the same amount in credits as an exact decimal string, so
`"delta_qcr": -1` comes with `"delta_credits": "-0.25"`.

## Lists

`limit` is 1 to 200, by default 50. `next_cursor` is passed back as `cursor`;
`null` means there are no more rows. On the balance list `next_cursor` is set
whenever the page is full, so the next page can be empty. `from` is inclusive
and `to` exclusive, both RFC 3339. An unknown or repeated parameter is a 400.

## Balances and ledger

- The plan is `free` when the organization has no entitlement row.
- `monthly_allowance_qcr` is the plan's allowance; `null` means unlimited.
- `topup_buckets` holds unexpired purchases, also used-up ones.
  `topup_remaining_qcr` leaves out purchases that have expired, even before the
  expiry is booked in the ledger.
- Reading books nothing: a renewal or expiry that is due stays due.
- The ledger filters by `bucket`, exact `reason`, `from` and `to`.

Each organization in a balance page, and each ledger page, adds one row to
`org_audit_events` of that organization (`operator.credits.balances_read`,
`operator.credits.ledger_read`). If that row cannot be written, the request
fails.

## Adjustments

```json
{ "delta_qcr": -8, "bucket": "monthly", "reason": "Refund of a failed run", "idempotency_key": "ticket-4711" }
```

One transaction writes one `manual_adjustment` ledger row, whose `ref_id` is the
idempotency key, the new balance, and one `operator.credits.adjusted` audit
event. Top-up expiries and a monthly renewal that are due are booked first.

- **Idempotency.** The key belongs to the organization and never expires. The
  first request answers 201. The same request again answers 200 with
  `"replayed": true` and the first result, also when another operator sends it.
  The same key with another delta, bucket or reason is
  `409 idempotency_key_conflict`.
- **Never below zero.** A bucket that holds too little is
  `409 insufficient_credits`. The other bucket is not used.
- **Top-up credits can only be removed.** They belong to a purchase with an
  expiry date, so a positive delta is `422 topup_credit_not_supported`. A
  negative delta takes from the purchase that expires first.
- A balance that would be too large is `422 balance_out_of_range`.

A refused request writes nothing and does not use up its key.

## The Stripe event log

Both webhook routes log every event whose signature is valid and that has a
well-formed event id. Logging never changes the webhook's answer: if it fails,
the cause goes to the server log as `stripe_event_log.write_failed` and the
event is processed as usual.

There is one entry per event id. Each delivery and each replay is an attempt
below it.

| Outcome | Meaning |
|---|---|
| `received` | An attempt started and recorded no result. It is running or was interrupted. |
| `processed` | Applied, including events that call for no change, such as an unpaid checkout |
| `duplicate` | The event had been applied before |
| `ignored_stale` | Skipped: `newer_event_applied` or `other_subscription` |
| `ignored_unhandled` | `event_type_not_handled`, or `org_unresolved` when the event names neither an organization nor a customer |
| `failed` | Not applied; `failure_reason` is a fixed code |

An entry that is `processed` or `ignored_stale` keeps that outcome. Later
duplicates raise `duplicate_count`; the filter `outcome=duplicate` finds them
too.

**What is stored.** Only the fields that processing reads: the event type and
time, Stripe ids, the organization id, amounts, currency, quantities, periods,
statuses and similar fixed words, and the plan, pack, purchase type and
auto-top-up flag from metadata. Each value is stored only if it has the expected
form. Emails, names, card details, other metadata and the signature are not
stored. Deliveries without a valid signature are not logged at all.

There is no automatic deletion. `stripe_event_log` and `stripe_event_attempts`
are under forced row security that no tenant scope satisfies.

## Replay

Fix the cause first, then replay with a reason:

```json
{ "reason": "Price map corrected" }
```

A replay runs the same code as the webhook. `stripe_events` and
`stripe_payment_dedup` decide whether the event applies, so an applied event is
a `duplicate` and grants nothing, and a failed event is applied once, also when
two replays run at the same time.

- 200 means the replay ran. Read `replay.outcome`: it can be `failed` again.
- `409 event_not_replayable`: the event was `ignored_unhandled`.
- `422 stored_payload_incomplete`: a value that processing needs was not
  stored. Resend the event from Stripe.
- `500 storage_error`: the replay did not run, or its result could not be
  recorded. Check the event, then repeat; an applied event is not applied again.

Every replay that ran is an attempt with actor, reason and result, and raises
`replay_count`. If it resolved the event to an existing organization, it is also
an `operator.stripe_event.replayed` event in `org_audit_events`. Refused replays
are not recorded.
