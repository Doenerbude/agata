# Agata

Agata is an open-source workflow engine. It runs business processes that are drawn as BPMN diagrams: it remembers where each process is, gives people their tasks, and gives work to other programs. It is written in Rust, needs only PostgreSQL, and comes with a web UI.

> **Agata is in early development** and not ready for production. There is no sign-in yet, so run it only on your own computer.

![A process instance in the web UI, with its diagram and the reason why it failed](images/instance.png)

## Try it

You need Git and Docker.

```sh
git clone https://github.com/Doenerbude/agata.git
cd agata
docker compose -f deploy/docker-compose.yml --profile full up --build
```

The first build takes a while. Then open <http://localhost:8080>. Under **Operate**, choose [order.bpmn](examples/order.bpmn), deploy it and start it with a variable `amount` of the type **Number** and the value 1500. Its task is then under **Tasks**.

## Guides

| I want to | Read |
|---|---|
| compare Agata with other engines | [README](https://github.com/Doenerbude/agata/blob/dev/README.md#compared-with-other-engines) |
| run a first process with `curl` | [A first process](api.md#a-first-process) |
| write a program that uses Agata | [REST API](api.md) |
| update a server, or go back to the version before | [Upgrades](api.md#upgrades) |
| move models and workers from Camunda 7 | [Moving from Camunda 7](migration-from-camunda-7.md) |
| check models and expressions in a terminal or in CI | [Command line](cli.md) |
| deploy, start and look up processes in a terminal or a script | [Commands for a server](cli.md#commands-for-a-server) |

## What works today

- **Processes** with exclusive and parallel gateways, user tasks, external tasks, send tasks and message events that workers do, elements that wait for a message, timers that wait for a date or a duration, timers that start processes on a schedule, deadlines and reminders at tasks, and async boundaries
- **Expressions** in FEEL, and the common JUEL expressions of Camunda 7
- **Failed jobs** are tried again, with pauses that you choose
- **The web UI** deploys models, starts and cancels processes, completes tasks and shows where a process is

Processes that a message starts, BPMN errors, subprocesses, forms in the UI, sign-in and DMN decision tables are missing.

## For contributors

- [How to contribute](https://github.com/Doenerbude/agata/blob/dev/CONTRIBUTING.md)
- [Requirements](02-requirements.md), [architecture](03-architecture.md) and [design system](04-design-system.md)
- [Architecture Decision Records](adr/README.md): why Agata is built the way it is
- [Changelog](https://github.com/Doenerbude/agata/blob/dev/CHANGELOG.md)

Agata is free software under the [AGPL, version 3 only](https://github.com/Doenerbude/agata/blob/dev/LICENSE.md). It is an independent project and not connected to Camunda or Operaton.
