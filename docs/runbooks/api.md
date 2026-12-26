# x
<!-- made by `UPDATE_OPENAPI=1 cargo test -p kh-api --test api` -->

### Every token

| Endpoint | Token for |
| --- | --- |
| `GET /api/jobs/{id}` | any app |
| `GET /api/openapi.json` | any app |
| `GET /api/token` | any app |

### `read`

| Endpoint | Token for |
| --- | --- |
| `GET /api/alerts` | any app |
| `GET /api/apps` | any app |
| `GET /api/apps/{slug}` | this app |
| `GET /api/apps/{slug}/schedules` | this app |
| `GET /api/apps/{slug}/schedules/{id}/runs` | this app |
| `GET /api/backups` | every app |
| `GET /api/backups/snapshots` | every app |
| `GET /api/backups/volumes` | every app |
| `GET /api/images` | every app |
| `GET /api/jobs` | any app |
| `GET /api/metrics/apps/{slug}` | this app |
| `GET /api/metrics/host` | every app |
| `GET /api/overview` | any app |
| `GET /api/settings` | every app |
| `GET /api/volumes` | any app |

### `logs`

| Endpoint | Token for |
| --- | --- |
| `GET /api/apps/{slug}/deployments/{id}/build-log` | this app |
| `GET /api/apps/{slug}/logs` | this app |
| `GET /api/apps/{slug}/schedules/{id}/runs/{run}` | this app |

### `deploy`

| Endpoint | Token for |
| --- | --- |
| `POST /api/apps/{slug}/deploy` | this app |
| `POST /api/apps/{slug}/deployments/{id}/rollback` | this app |

### `operate`

| Endpoint | Token for |
| --- | --- |
| `POST /api/apps/{slug}/restart` | this app |
| `POST /api/apps/{slug}/schedules/{id}/run` | this app |
| `POST /api/apps/{slug}/start` | this app |
| `POST /api/apps/{slug}/stop` | this app |
| `POST /api/backups/run` | every app |

### `configure`

| Endpoint | Token for |
| --- | --- |
| `POST /api/apps` | every app |
| `PUT /api/apps/{slug}` | this app |
| `PUT /api/apps/{slug}/auto-deploy` | this app |
| `PUT /api/apps/{slug}/cache` | this app |
| `PUT /api/apps/{slug}/database` | this app |
| `POST /api/apps/{slug}/database/grow` | this app |
| `PUT /api/apps/{slug}/domains` | every app |
| `DELETE /api/apps/{slug}/env/{name}` | this app |
| `PUT /api/apps/{slug}/env/{name}` | this app |
| `DELETE /api/apps/{slug}/git-access` | this app |
| `PUT /api/apps/{slug}/git-access` | this app |
| `POST /api/apps/{slug}/schedules` | this app |
| `DELETE /api/apps/{slug}/schedules/{id}` | this app |
| `PUT /api/apps/{slug}/schedules/{id}` | this app |
| `DELETE /api/apps/{slug}/volume` | this app |
| `PUT /api/apps/{slug}/volume` | this app |
| `POST /api/apps/{slug}/volume/grow` | this app |
| `PUT /api/apps/{slug}/web-protection` | this app |
| `POST /api/templates/wordpress` | every app |

### `data`

| Endpoint | Token for |
| --- | --- |
| `GET /api/apps/{slug}/database/dump` | this app |
| `POST /api/apps/{slug}/database/dump` | this app |
| `DELETE /api/apps/{slug}/files` | this app |
| `GET /api/apps/{slug}/files` | this app |
| `GET /api/apps/{slug}/files/content` | this app |
| `PUT /api/apps/{slug}/files/content` | this app |
| `POST /api/apps/{slug}/files/folder` | this app |
| `POST /api/apps/{slug}/files/rename` | this app |
| `GET /api/apps/{slug}/files/text` | this app |
| `PUT /api/apps/{slug}/files/text` | this app |

<!-- end -->
