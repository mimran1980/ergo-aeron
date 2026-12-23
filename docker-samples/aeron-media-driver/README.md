# Java media driver and Archive

The [ticker example](../README.md) uses Java's `ArchivingMediaDriver` to run the driver
and recording service in one process. The build reads the Aeron version from
`ergo-aeron-src/aeron/version.txt`.

`start.sh` converts environment names to Java properties and preserves their values.
For example, `AERON_THREADING_MODE=SHARED` becomes `-Daeron.threading.mode=SHARED`.
