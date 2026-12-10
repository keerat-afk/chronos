# Public demo deployment

The local `compose.yaml` remains the reproducible development environment. The web image now builds React assets and serves them through Caddy, which proxies REST and WebSocket requests to the Rust services. The proxy rejects direct write requests to `/api`; recording new demo runs goes through `/demo/run`.

## Railway plan

1. Import `compose.railway.yaml` into a Railway project connected to `keerat-afk/chronos`.
2. Verify five services were created: engine, gateway, inventory, payment, and web. Each Rust service uses the root Dockerfile; web uses `web/Dockerfile`.
3. Verify each service's command, port, and environment variables match the Compose file. Railway's private DNS names should resolve as `SERVICE.railway.internal`.
4. Attach persistent volumes at `/data` to engine, inventory, and payment. Verify database files remain after restarting those services.
5. Generate a public domain for **web only** and target its listening port. Leave the other four services on private networking.
6. Run normal and failure scenarios through the public web URL. Verify `/api/runs` returns the new run after a restart, the WebSocket reconnects, and replay state changes with the cursor.

This configuration is prepared but needs a Railway account connection and a deployment verification before it can be called live. Railway's trial and free plans have usage limits; a sustained public demo may require a paid plan. This single-writer SQLite design is suitable for a small demonstration, not a highly available service.
