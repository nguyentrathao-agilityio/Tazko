# GitHub and GitLab

A company owner connects a code server under **Integrations → Code hosting**. Cards then show the title, state (open, merged, closed, draft) and author of each pull request or merge request linked in their description.

## Servers

- `github.com` and `gitlab.com` can always be connected.
- A self-hosted GitLab server can be connected only after a server admin lists its host name in `TAZKO_GIT_HOSTS` (for example `TAZKO_GIT_HOSTS=git.example.com,gitlab.internal.example`). Only `https://` is used. Every request goes through the same address guard as outgoing webhooks: private, loopback and link-local addresses are refused unless `TAZKO_WEBHOOKS_ALLOW_LOCAL=1` (development only), and redirects are not followed.
- One connection per server and company, up to 10 servers. A self-hosted server listed in `TAZKO_GIT_HOSTS` is treated as GitLab.

## Tokens

- A read-only token is enough: on GitHub a fine-grained personal access token with **Pull requests: Read** on the repositories you link; on GitLab a personal, group or project access token with `read_api`.
- When the token is saved, Tazko checks it (`GET /user`) and stores the account name it belongs to.
- The token is encrypted (ChaCha20-Poly1305, with a key derived from the server secret and bound to the company and server) in the company database, is never sent back to the browser and cannot be read with an API token. Disconnecting deletes it.
- Connecting and disconnecting are written to the company audit log under Integrations.

## Link previews

- `GET /api/v1/c/{company}/boards/{board}/cards/{card}/changes` answers `{ changes: [...] }` for the first 5 pull or merge request links in that card's description. It follows the card's access rules: only people (and API tokens) who can open the card get previews, and only for links written on it.
- Each entry is `{ connected, provider, repo, number, url, title, state, draft, author }`, or `{ connected: false, ... }` when that server is not connected, or `{ connected: true, error, ... }` when the server refuses or the token cannot be read (after the server secret changed: disconnect and connect again).
- Addresses recognised: `https://github.com/<owner>/<repo>/pull/<n>` (also `/files`, `/commits`) and `https://<gitlab host>/<group>/<project>/-/merge_requests/<n>` (groups may be nested). The link shown is rebuilt from that address, never taken from the server's answer.
- Answers are cached for 5 minutes per company (errors for 1 minute) and dropped at once when a server is connected or disconnected. Each person can cause 60 fetches a minute; at most 8 fetches run at the same time on the server.
- Titles and authors come from the company's token, so anyone who can open a card sees the title of a pull request linked on it, even if they have no account on the code server.

## Events: link cards by number

- On a connected server's row press **Set up events**. Tazko shows an address (`/api/v1/in/git/<company>/<connection>`) and a secret once; pressing it again replaces the secret.
- **GitHub:** repository or organisation Settings → Webhooks → Add webhook. Payload URL = the address, content type `application/json`, Secret = the secret, events: *Pull requests* and *Pushes*. Tazko checks `X-Hub-Signature-256` (HMAC-SHA256 of the raw body).
- **GitLab:** project or group Settings → Webhooks. URL = the address, Secret token = the secret, triggers: *Merge request events* and *Push events*. Tazko checks `X-Gitlab-Token`.
- A card is linked when its number appears as `#123` in a merge request title, a commit message or a branch name, or when a branch part starts with the number (`123-login`, `feature/123_login`). Links appear on the card under its description, with the state of merge requests kept up to date, and the card activity shows "linked a merge request / commit / branch".
- Only links on the connected server are stored (`https://github.com/...` or `https://<gitlab host>/...`). At most 20 card numbers are handled per event, 120 events a minute per connection; bodies up to 1 MB.
- Events stop (`404`) when the owner who connected the server is no longer a company owner, or when the connection is removed. A wrong signature answers `401`.

### Board rule: merged → move

- Board menu → **Code links** (project owners): "When a linked merge request is merged, move the card to" a list of that board. The card goes to the end of the list and the activity shows the move. Archived cards, closed boards and cards already in that list are left alone. Moves made this way are not added to anyone's undo history.

## Not yet

- Previews for issues or commits.
