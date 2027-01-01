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
- `X-Anseo-Operator-Actor`: the person making the request, as ASCII text of at
  most 200 bytes. When it is missing, blank or not ASCII, the answer is
  `401 operator_actor_required`; when it is too long, the answer is
  `400 invalid_operator_actor`. The API does not check who the value names; the
  caller must fill it from a signed-in user.

Refusals by the routes themselves are `{"error": "<code>", "message": "<text>"}`.
A database failure is `500 storage_error`, and its cause is only in the server
log. There is one exception: when the database fails while a replayed event is
processed, but the result can still be recorded, the answer is 200 with the
outcome `failed` and the reason `internal_error`. The log line then has no
further detail.

A request can also be refused before it reaches the route, in another form:

- 401 or 403 with an empty body, as above.
- 503 with an empty body when `ANSEO_OPERATOR_API_KEY` is not set.
- On a hosted deployment, `400 mixed_credentials`, with `detail` instead of
  `message`, when a bearer token and a key are sent together.
- A plain-text 400 when an id in the path is not valid UTF-8.

On the two POST routes, a body that is too large is `413 invalid_body` and one
that is not sent as JSON is `415 invalid_body`.

## Amounts

Amounts are whole quarter-credits: 4 `qcr` are 1 credit. In a response, each
`*_qcr` value comes with the same amount in credits as an exact decimal string,
so `"delta_qcr": -1` comes with `"delta_credits": "-0.25"`.

## Lists

`limit` is 1 to 200, by default 50. `next_cursor` is passed back as `cursor`;
`null` means there are no more rows. On the balance list `next_cursor` is set
whenever the page is full, so the next page can be empty. The ledger and the
event list also take `from` (inclusive) and `to` (exclusive), both RFC 3339. An
unknown or repeated parameter is a 400.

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
fails; rows already written for other organizations of the page stay.

## Adjustments

```json
{ "delta_qcr": -8, "bucket": "monthly", "reason": "Refund of a failed run", "idempotency_key": "ticket-4711" }
```

One transaction writes one `manual_adjustment` ledger row, whose `ref_id` is the
idempotency key, the new balance, and one `operator.credits.adjusted` audit
event. Top-up expiries, the monthly renewal of an annual subscription and the
end of a cancelled subscription are booked first when they are due. Expiries and
renewals have ledger rows of their own; the end of a subscription has one only
when monthly credits were left.

- **Idempotency.** The key belongs to the organization and never expires. The
  first request answers 201. The same request again answers 200 with
  `"replayed": true` and the first result, also when another operator sends it.
  A repeat writes nothing. The same key with another delta, bucket or reason is
  `409 idempotency_key_conflict`. Invalid input (400) and a positive top-up
  delta (422) are refused before the key is looked up, so they get their own
  answer also when the key was used.
- **Range.** A delta of zero, or outside -2147483647 to 2147483647, is
  `400 invalid_delta_qcr`.
- **Never below zero.** A bucket that holds too little is
  `409 insufficient_credits`. The other bucket is not used.
- **Top-up credits can only be removed.** They belong to a purchase with an
  expiry date, so a positive delta is `422 topup_credit_not_supported`. A
  negative delta takes from the purchase that expires first, then from the next.
- **No balance yet.** A positive adjustment creates the balance with that amount
  and nothing else. For an annual subscription the first renewal is then 30 days
  away.
- The grant for a paid subscription checkout or invoice and the monthly renewal
  of an annual subscription set the monthly balance to the plan's allowance. What
  is left of an earlier monthly adjustment is then replaced.
- A monthly balance that would be above 2147483647 qcr is
  `422 balance_out_of_range`.

A refused request writes nothing and does not use up its key.

## The Stripe event log

Both webhook routes log every event whose signature is valid and that has a
well-formed event id. Logging never changes the webhook's answer: if it fails,
the cause goes to the server log as `stripe_event_log.write_failed` and the
event is processed as usual.

There is one entry per event id. Each logged delivery and each replay that
started is an attempt below it.

| Outcome | Meaning |
|---|---|
| `received` | No result is recorded. The attempt is running, was interrupted, or its result could not be written. |
| `processed` | Applied, including events that call for no change, such as an unpaid checkout |
| `duplicate` | The event had been handled before: applied, or skipped as `ignored_stale` |
| `ignored_stale` | Skipped: `newer_event_applied` or `other_subscription` |
| `ignored_unhandled` | `event_type_not_handled`, or `org_unresolved` when the event names neither a valid organization id nor a customer |
| `failed` | The event could not be read, or processing it ended with an error; `failure_reason` is a fixed code. Normally nothing was applied; the exceptions are below. |

An entry that is `processed` or `ignored_stale` keeps that outcome, and one that
is `duplicate` changes only to one of those two. Recorded duplicate deliveries
raise `duplicate_count`; duplicate replays do not. The filter
`outcome=duplicate` also finds events with a `duplicate_count` above zero.

An event that is `received` or `failed` may still have been applied: when a
delivery or replay applied it but the result was not recorded, or when the
database connection was lost during the commit. Replaying it is safe.

**What is stored.** Only fields from a fixed allow-list. For an event type
without a handler these are the event id, type and time. For the other types the
list covers what processing reads: also Stripe ids, the organization id, amounts,
currency, quantities, periods, the end of a trial, statuses and similar fixed
words, the cancellation flag, and the plan, pack, purchase type and auto-top-up
flag from metadata. A value is stored only if it has the form its field must
have. The fields for emails, names and card details, other metadata and the
signature are not on the list. Deliveries without a valid signature are not
logged at all.

There is no automatic deletion. `stripe_event_log` and `stripe_event_attempts`
are under forced row security that no tenant scope satisfies.

## Replay

Fix the cause first, then replay with a reason:

```json
{ "reason": "Price map corrected" }
```

A replay runs the same code as the webhook. `stripe_events` and
`stripe_payment_dedup` keep an event from being applied twice, also when two
replays run at the same time. So replaying an event that was handled before
grants nothing. Its outcome is then `duplicate`, or `failed` when something goes
wrong before the duplicate test is done. For example, for an event from
`/v1/webhooks/stripe`, the invoice of a paid subscription checkout is read from
Stripe first. An entry that was `processed`, `ignored_stale` or `duplicate` then
keeps its outcome; an entry that was `received` or `failed` takes the new one.

- 200 means the replay ran. Read `replay.outcome`: it can be `failed` again.
- `409 event_not_replayable`: the event was `ignored_unhandled`.
- `422 stored_payload_incomplete`: one of two cases.
  - The event type has no handler, and the event was logged as
    `unreadable_event`. Then there is nothing to process.
  - The stored payload does not hold everything processing reads. Resending the
    event from Stripe runs the webhook on the original event. If the reason was
    `missing_required_field` or `unreadable_event`, that fails in the same way
    until the event or the API is corrected.
- `500 storage_error`: the replay did not run, or its result could not be
  recorded, or the event could not be read afterwards. Check the event, then
  repeat; an applied event is not applied again.

Every replay that started is an attempt with actor and reason, and raises
`replay_count`. Its result is there too, unless it could not be recorded; then
the attempt stays `received`. When the replay resolved the event to an existing
organization, a recorded result is also an `operator.stripe_event.replayed`
event in `org_audit_events`. Refused replays are not recorded.
