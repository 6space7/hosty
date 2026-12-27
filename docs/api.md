# API, CLI and MCP

All three use an API token from Settings, API tokens. A token has the rights of its owner; a read-only token cannot change anything and does not see secret values.

## REST API

```sh
curl -H "Authorization: Bearer $HOSTY_TOKEN" https://hosty.example.com/api/v1/projects
```

Requests and responses are JSON. Errors have the form `{"error": "What went wrong"}`. The OpenAPI document at `/api/v1/openapi.json` lists every endpoint, with the role each one needs in `x-access`.

Deploy an image and wait for it:

```sh
curl -X POST "$HOSTY/api/v1/projects/my-project/services" -H "Authorization: Bearer $HOSTY_TOKEN" -H "content-type: application/json" \
  -d '{"name":"web","config":{"source":{"type":"image","image":"nginx:alpine"},"port":80}}'
curl "$HOSTY/api/v1/deployments/$ID" -H "Authorization: Bearer $HOSTY_TOKEN"   # until finished_at is set
```

Log and event endpoints ending in `/stream`, and `/events`, are server-sent events.

## CLI

The same `hosty` binary is the client.

```sh
hosty login https://hosty.example.com   # asks for a token
cd my-app
hosty up                                # creates an application on first use, then deploys this directory
hosty logs -f
hosty env set KEY=value
hosty rollback
```

`hosty up` links the directory to its application, so later commands need no arguments. Elsewhere, name the service as `project/service`. `hosty api GET /projects` calls any endpoint. In CI, set `HOSTY_URL` and `HOSTY_TOKEN` instead of signing in.

## MCP

Hosty is a [Model Context Protocol](https://modelcontextprotocol.io) server, so an AI assistant can deploy, read logs and find out why a release failed.

```sh
claude mcp add --transport http hosty https://hosty.example.com/mcp --header "Authorization: Bearer $HOSTY_TOKEN"
```

Clients that only start local programs can run `hosty mcp`, which uses the CLI's sign-in. Give the assistant a read-only token if it should only look.
