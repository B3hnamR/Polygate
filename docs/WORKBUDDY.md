# WorkBuddy in PolyGate

PolyGate connects directly to WorkBuddy from TypeScript. No local panel, helper executable, Docker image or Go runtime is required. This is an experimental client of the service endpoints used by WorkBuddy. Availability and login requirements can change.

1. Open **WorkBuddy** in the header. Configure **Routing** first if needed.
2. Choose Global, China, or the legacy WorkBuddy site and select **Add account**. Use **Continue in browser** to authorize. Keep the WorkBuddy page open while it checks for completion for up to five minutes.
3. Review the catalog, select models and choose **Enable and import**. Use **Playground** for a real request. Requests may spend credits. An unknown price does not mean free.
4. Use **Manage** to edit a group or note, refresh the balance, view credit history, or remove a local account. Removal does not delete the upstream account.
5. Use **Claim daily bonus** in the accounts toolbar to run WorkBuddy's daily check-in across every account that is not marked disabled. PolyGate checks each account's campaign status first and skips accounts that are already checked in or whose check-in campaign is inactive (`active: false`). The dashboard summarizes how many accounts were claimed, already claimed, inactive or failed without stopping the rest of the pool, and refreshes parent health counts. PolyGate attempts to refresh balances for claimed accounts (refresh failures are ignored); successful balance changes appear in credit history.

## How it works

The gateway stores account credentials, group labels and balances in the encrypted settings vault. Sign-in, discovery, billing, session refresh, daily check-in and chat use the provider route. The model prefix determines the eligible region. For example, PolyGate sends only the model part of `workbuddy/global:example` to an eligible Global account. Capacity counts enabled accounts whose last catalog included that model; accounts with zero remaining balance are still counted (and selected) for models whose catalog price or promo price is `x0.00`, since zero-cost models can be served without spending credits. Capacity does not guarantee quota.

**Settings → Account scheduling** (also **Account scheduling** on the WorkBuddy page) affects PolyGate requests:

- **Weighted** favors higher known balances and fewer active requests.
- **Round robin** rotates per model.
- **Sequential** uses the first eligible account while it stays eligible.
- **Least recently used (LRU)** picks the eligible account with the oldest `lastUsed` timestamp (breaking ties by fewest active requests) and stamps that account's last-used time when it is picked, so usage can spread across eligible accounts offering the requested model, including newly added accounts after their catalog is refreshed.

Pause excludes an account from new selections. These policies are local implementations.

Credit history retains up to 100 observed balance changes per account, including top-ups and daily check-in rewards. PolyGate checks at login, on manual refresh, after a daily check-in claim and after chat activity at most once per five minutes automatically. The history is not an itemized invoice.

Claude Code and Anthropic-compatible clients connect to PolyGate at `POST /v1/messages` with a `pg_` client key. PolyGate converts Messages requests to chat upstream and sends a fixed set of upstream headers, so client headers such as `x-anthropic-billing-header` are never forwarded to WorkBuddy. See [Using Polygate with Claude Code and Claude Desktop](CLAUDE-CLIENTS.md) for setup examples.

If upgrading from the old connector, sign in again and reselect models. PolyGate disables the old connection, discards the panel URL and key from its active settings and does not import panel credentials or history. Custom OpenAI providers remain separate.
