# Ticker example

Run [the Docker test or Kubernetes pod](../README.md) with the Java Archive.
`ticker_writer` generates local prices by default. Pass `--live` for Binance.
`ticker_reader` uses `ReplayLimit::FollowLive` to read the history and new prices
through one IPC subscription. Pass `--check` to both programs for the finite test.
