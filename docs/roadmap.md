# Roadmap

What Hosty does not do yet, roughly in the order it seems useful. Issues and discussion are welcome before you start on one.

- **Build servers**, so small servers never build.
- **Single sign-on.**
- **Databases in previews**: a preview gets its own variables, but not its own copy of a database.
- **Point-in-time recovery** for PostgreSQL.
- **Replicas on several servers** with a private network between them.
- **A hosted control plane** for people who want to bring only servers.

## Known limits

- Services that call each other inside a project may reach a container that is still starting during a deployment of the callee. Traffic through a domain never does.
- Restoring a PostgreSQL backup replaces what the backup contains. Tables created after it was taken stay.
- Backing up volumes pauses the containers for as long as the copy takes. Databases inside Compose stacks are copied as files this way, not dumped.
- A domain with a certificate from the built-in authority (`tls: internal`) still reloads the proxy when it is added or removed, as does a change of the certificate e-mail. A reload can close a few connections without an answer on a busy server, and answer a request it was about to retry with a 502. Everything else, public domains included, no longer reloads.
- A public domain gets its certificate at its first HTTPS request. Hosty makes that request itself when the domain is added, so visitors rarely wait for it.
- If a certificate cannot be issued, for example because DNS does not point to the server yet, the proxy keeps trying in the background, less and less often. It also does so for a domain that was removed in the meantime, until the proxy restarts.
