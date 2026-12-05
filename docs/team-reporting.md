# Owner health reporting

Run `shellboy-team report REPORTER.json` once on each chosen
interval (for example an owner schedule). Set `shellboy` to the absolute local
CLI path, `data_dir` to the local owner directory, `service_threads` to the
approved service Thread IDs, and `transport` to the restricted SSH argv.
Use one fixed `receive-health` command per reporting route, with a receiver
config containing `shellboy`, `data_dir`, `thread` (the admin Thread), and
`route` (the provisioned sender label). The client cannot supply the label or
destination. See [transport](team-transport.md) for key and host boundaries.

Each successful sample confirms the sender's `status` call, includes the local
Core `version` (for example, `0.24.0`) and numeric `protocol` (for example, `95`)
as separate facts, includes selected numeric storage facts, and lists
configured services currently disabled with a failed or unexpected-exit latest
execution. It does not forward notice text, commands, paths, shell output,
Thread content, or credentials. A disabled service with a stopped execution
is not a failure. The collector submits an ordinary local message; acceptance
is not proof of model delivery. There are no reply duties for reports.

An unavailable owner or receiver leaves the sample unconfirmed. The next
interval sends a new sample, not a replay; the admin should treat a missing
sample as stale, not proof of outage. This is not an admin command channel.
