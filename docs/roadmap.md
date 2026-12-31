# Roadmap

Where Hosty is going. The order within a section is the order we expect to work in, but none of it is a promise or a date. If you want to help with an item, open an issue or a discussion first so the work is not done twice. What has shipped is in the [changelog](../CHANGELOG.md).

## Now

Being worked on, or next in line.

- **A security review of Hosty itself**: backups, scheduled commands, uploads and the SSH connection to other servers, where a mistake would hand someone the server.
- **More service templates** ([#7](https://github.com/Oddworks-Labs/hosty/issues/7)). There are 14 today.
- **Looking after the server**: clearing the build cache before the disk fills, and backing up Hosty's own database and keys.
- **Usage alerts**: a notification when a disk is nearly full or a service stays close to its memory limit.
- **Smaller images for Next.js** by building in standalone mode.

## Next

Planned, not started.

- **Sleeping idle apps**: an app nobody visits stops, and wakes on the next request, so more projects fit on a small server.
- **Plain reasons for failures**: out of memory, wrong port, missing variable, with what to do about it.
- **Password protection** for a domain, for previews and staging sites.
- **Environments**: staging and production copies of a project, each with its own variables.
- **Gitea and Bitbucket** as sources, beside GitHub and GitLab.
- **More backup destinations**: SFTP and WebDAV, beside S3.
- **Single sign-on** with OIDC ([#9](https://github.com/Oddworks-Labs/hosty/issues/9)).
- **Build servers**, so small servers never build.
- **Databases in previews** ([#10](https://github.com/Oddworks-Labs/hosty/issues/10)): a preview gets its own variables, but not its own copy of a database.

## Later

Wanted, with open questions.

- **Moving a project** between Hosty installations, and importing one from Coolify or Dokploy.
- **A public status page** for the services of a project.
- **A "Deploy on Hosty" button** for the README of any repository.
- **Sandboxes for AI agents**: throwaway containers through the MCP server.
- **Point-in-time recovery** for PostgreSQL.
- **Replicas on several servers** with a private network between them.
- **A hosted control plane** for people who want to bring only servers.

## Not planned

- **Kubernetes or Docker Swarm.** Hosty talks to Docker directly, and stays small because of it.

## Known limits

- Services that call each other inside a project may reach a container that is still starting during a deployment of the callee. Traffic through a domain never does.
- Restoring a PostgreSQL backup replaces what the backup contains. Tables created after it was taken stay.
- Backing up volumes pauses the containers for as long as the copy takes. Databases inside Compose stacks are copied as files this way, not dumped.
- A domain with a certificate from the built-in authority (`tls: internal`) still reloads the proxy when it is added or removed, as does a change of the certificate e-mail. A reload can close a few connections without an answer on a busy server, and answer a request it was about to retry with a 502. Everything else, public domains included, no longer reloads.
- A public domain gets its certificate at its first HTTPS request. Hosty makes that request itself when the domain is added, so visitors rarely wait for it.
- If a certificate cannot be issued, for example because DNS does not point to the server yet, the proxy keeps trying in the background, less and less often. It also does so for a domain that was removed in the meantime, until the proxy restarts.
