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

## Not yet

- Signed git events that link cards by number and move cards when a merge request is merged.
- Previews for issues or commits.
