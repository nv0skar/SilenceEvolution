# Introduction

## What is Silence?

_Silence_ is an educational framework for deploying APIs based on a MySQL schema and the web applications that use them.

Point it to a MySQL (or MariaDB) database and it serves a REST API for every table, with authentication, an admin panel and a static files server for your front-end. It's meant for students: the database is the project, and everything else (routing, sessions, roles, connection pooling...) is already there.

> _Silence_ is the evolution of the original Python Silence used in the IISSI courses (University of Seville), rewritten on top of [Waveless](https://nv0skar.github.io/waveless).

A request goes through these layers:

```viz
digraph SilenceFlow {
    rankdir=LR;
    splines=true;
    node [fontname="Helvetica", style="rounded"];
    edge [fontname="Helvetica"];

    Browser  [shape=circle, label="Browser"];
    Static   [shape=box, label=< Static files<BR /><FONT POINT-SIZE="10">web/ and admin/</FONT> >];
    Router   [shape=diamond, label=< /api >];
    Auth     [shape=box, label=< Session<BR /><FONT POINT-SIZE="10">cookie, roles</FONT> >];
    Internal [shape=box, label=< Internal endpoints<BR /><FONT POINT-SIZE="10">/api/internal</FONT> >];
    Api      [shape=box, label=< Your endpoints<BR /><FONT POINT-SIZE="10">/api/v1</FONT> >];
    MySQL    [shape=cylinder, label="MySQL"];

    Browser -> Static [label=" / "];
    Browser -> Router;
    Router -> Auth;
    Auth -> Internal;
    Auth -> Api;
    Internal -> MySQL [style=dashed];
    Api -> MySQL;
}
```

## Reasoning about a Silence project

A Silence project is a folder with:

- `config.json`: the project's settings (see [`config.json` file](/guide/reference/project/)).
- `endpoints/`: your endpoints, as JSON files, each defining multiple endpoints (see [Endpoints](/guide/reference/endpoints)).
- `tests/`: your endpoints' tests, and the composed tests in `tests/composed/` (see [Tests](/guide/reference/tests)).
- `web/` (or `static/`): your front-end, served at `/`.
- `admin/` (optional): your own admin panel, served at `/admin` instead of the embedded one.
- `.silence/`: Silence's own files (the pulled templates' merge base and the JS API's templates overrides).

When you create a new project these files are generated with sensible defaults.

On top of your endpoints, Silence serves:

- An endpoint for every operation on every table (`GET`, `POST`, `PUT` and `DELETE`), discovered from the database's schema. Your endpoints replace the auto-generated ones with the same route.
- The authentication endpoints (`/api/internal/login`, `signup`, `logout` and `whoami`).
- The internal endpoints used by the admin panel (`/api/internal/admin/...`, see [Admin panel](/guide/reference/admin)).

> Everything the admin panel does is done through the internal endpoints, so anything can be scripted with plain HTTP requests too.
