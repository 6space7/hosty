# Roadmap

What Hosty does not do yet, roughly in the order it seems useful. Issues and discussion are welcome before you start on one.

- **GitHub App.** Accounts are connected with an access token today. An App would allow one-click installation and narrower permissions.
- **Notifications** for failed deployments, unhealthy services and failed backups, by email and webhook.
- **Scheduled commands** inside a service.
- **Build servers**, so small servers never build.
- **Teams** that own projects, with roles per project.
- **Two-factor sign-in** and single sign-on.
- **Databases in previews**: a preview gets its own variables, but not its own copy of a database.
- **Point-in-time recovery** for PostgreSQL.
- **Replicas on several servers** with a private network between them.
- **A hosted control plane** for people who want to bring only servers.

## Known limits

- Services that call each other inside a project may reach a container that is still starting during a deployment of the callee. Traffic through a domain never does.
- Restoring a PostgreSQL backup replaces what the backup contains. Tables created after it was taken stay.
- Backing up volumes pauses the containers for as long as the copy takes. Databases inside Compose stacks are copied as files this way, not dumped.
- Adding or removing an address reloads the proxy: a domain, a new service or a preview. Each reload can drop a few connections to any application on a busy server (about two per reload in our load test). Deploying a new version of an existing service does not, unless its number of replicas changed.
