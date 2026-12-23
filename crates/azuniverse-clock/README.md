# azuniverse-clock

Injectable clocks for application code. `SystemClock` reads wall time;
`TestClock` supports setting, advancing, freezing, and resuming time so tests
can exercise expiry and other time boundaries without sleeps. The crate also
parses RFC 3339 timestamps and supported ISO 8601 durations.

`answer_clock_request` is the text side of the shared `/clock` admin routes, without
HTTP types. Products use it through `TestClockRoutes` in `azuniverse-runtime`, which
checks who sent the request first.

Licensed under either the [MIT license](LICENSE-MIT) or [Apache License 2.0](LICENSE-APACHE).
