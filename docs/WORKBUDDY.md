# WorkBuddy in PolyGate

PolyGate connects directly to WorkBuddy from TypeScript. No local panel, helper executable, Docker image or Go runtime is required. This is an experimental client of the service endpoints used by WorkBuddy. Availability and login requirements can change.

1. Open **WorkBuddy** in the header. Configure **Routing** first if needed.
2. Choose Global, China, or the legacy WorkBuddy site and select **Add account**. Use **Continue in browser** to authorize. Keep the WorkBuddy page open while it checks for completion for up to five minutes.
3. Review the catalog, select models and choose **Enable and import**. Use **Playground** for a real request. Requests may spend credits. An unknown price does not mean free.
4. Use **Manage** to edit a group or note, refresh the balance, view credit history, or remove a local account. Removal does not delete the upstream account.

## How it works

The gateway stores account credentials, group labels and balances in the encrypted settings vault. Sign-in, discovery, billing, session refresh and chat use the provider route. The model prefix determines the eligible region. For example, PolyGate sends only the model part of `workbuddy/global:example` to an eligible Global account. Capacity counts enabled accounts whose last catalog included that model. It does not guarantee quota.

**Settings → Account scheduling** affects PolyGate requests. Weighted favors higher known balances and fewer active requests. Round robin rotates per model and sequential uses the first eligible account. Pause excludes an account from new selections. These policies are local implementations.

Credit history retains up to 100 observed balance changes per account, including top-ups. PolyGate checks at login, on manual refresh and after chat activity at most once per five minutes automatically. The history is not an itemized invoice.

If upgrading from the old connector, sign in again and reselect models. PolyGate disables the old connection, discards the panel URL and key from its active settings and does not import panel credentials or history. Custom OpenAI providers remain separate.
