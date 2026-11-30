# GitHub and GitLab

A company owner connects a code server under **Integrations → Code hosting**. Cards then show the title, state (open, merged, closed, draft) and author of each pull request or merge request linked in their description.

## Servers

- `github.com` and `gitlab.com` can always be connected.
- A self-hosted GitLab server can be connected only after a server admin lists its host name in `TAZKO_GIT_HOSTS` (for example `TAZKO_GIT_HOSTS=git.example.com,gitlab.internal.example`). Only `https://` is used. Every request goes through the same address guard as outgoing webhooks: private, loopback and link-local addresses are refused unless `TAZKO_WEBHOOKS_ALLOW_LOCAL=1` (development only), and redirects are not followed.
- One connection per server and company, up to 10 servers.

## Tokens

- A read-only token is enough: on GitHub a fine-grained personal access token with **Pull requests: Read** on the repositories you link; on GitLab a personal, group or project access token with `read_api`.
- When the token is saved, Tazko checks it (`GET /user`) and stores the account name it belongs to.
- The token is encrypted (ChaCha20-Poly1305, with a key derived from the server secret) in the company database, is never sent back to the browser and cannot be read with an API token. Disconnecting deletes it.
- Connecting and disconnecting are written to the company audit log under Integrations.

## Link previews

- `GET /api/v1/c/{company}/integrations/git/preview?url=<address>` (any company member) answers `{ connected, provider, repo, number, title, state, draft, author, url }`, or `{ connected: false, ... }` when that server is not connected, or `{ connected: true, error }` when the server refuses.
- Addresses recognised: `https://github.com/<owner>/<repo>/pull/<n>` and `https://<gitlab host>/<group>/<project>/-/merge_requests/<n>` (groups may be nested).
- Answers are cached for 5 minutes per company; each person can ask for 60 previews a minute.
- What a member sees comes from the connected token, not from the member's own account, so link only to repositories the whole company may see.

## Not yet

- Signed git events that link cards by number and move cards when a merge request is merged.
- Previews for issues or commits.
