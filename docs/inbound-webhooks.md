# Incoming webhooks

A project owner can give a board one or more secret addresses (Board menu → Incoming webhooks). Another tool sends JSON to the address and Tazko creates or updates a card.

## Sending

```
POST https://<tazko>/api/v1/in/<company>/<secret>
Content-Type: application/json

{ "id": "E-17", "title": "Checkout fails", "description": "**Steps**: open the cart", "labels": ["Bug"], "due": "2030-01-02" }
```

- Answer `201` with `{ "card": 142, "created": true }` for a new card, `200` when a card with the same `id` from this webhook already exists and was updated.
- `400` the body is not JSON, `413` larger than 64 KB (refused before it is read, so it is not in the delivery log; neither are requests refused with `429`, so a flood cannot push real deliveries out of the log), `422` no title at the mapped place, `409` the board is closed, `429` more than 60 requests a minute to one webhook, or 600 a minute from one client address to the webhooks of one company (with `Retry-After`), `404` unknown, replaced or turned-off address.
- No cookie or CSRF token is used: the secret in the address is the only credential. Treat the address like a password.

## Field mapping

Each field is a JSON pointer into the body. Defaults: title `/title`, description `/description` (Markdown, sanitised), labels `/labels` (an array of names, an array of objects with a `name`, or a comma-separated string; names not on the board are noted in the delivery log; labels are only added, never removed), due `/due` (unix seconds, `YYYY-MM-DD` at noon UTC, or an ISO date and time such as `2030-01-02T10:00:00Z` or `+07:00`), id `/id` (up to 200 characters). An empty pointer ignores that field. Presets for common senders can fill this mapping later.

## Safety

- Only the hash of the secret is stored; the address is shown once when created or replaced.
- A webhook works only while the project owner who added it is still an owner of the project, while the project is neither archived nor deleted, and, on a restricted board, while that owner still has access to the board.
- Webhooks can be managed only from a signed-in session, not with an API token, so a revoked token leaves no webhook behind.
- A mapped card in an archived list is not updated; a new card is added instead.
- Cards are changed in the name of that owner: the activity log shows their name.
- Changes show in the card activity like edits made by hand, but they are not added to anyone's undo history. A delivery that changes nothing leaves the card as it is.
- If the audit entry cannot be written, the webhook still works and the address is still shown; the failure is written to the server log.
- Every request for a known address is logged (status, card, id, note); the last 200 per webhook are kept and shown under Deliveries. Adding, replacing and turning off a webhook is written to the company audit log.
