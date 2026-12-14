# Live demo deployment

The earlier release was deployed at [chronos-demo-production.up.railway.app](https://chronos-demo-production.up.railway.app). On 11 December 2026, the dashboard, normal and latency runs, causal findings, replay state, WebSocket handshake, and run persistence after a service restart were checked through this URL.

The laboratory changes in this checkout are local. Neither cloud packaging option enables experiments by default. Use the local Compose stack for branch creation and CQL through Studio.

The production demo uses `Dockerfile.demo`. It runs the engine, gateway, inventory, payment, and Caddy as five concurrent processes in one container. Caddy serves the built React dashboard and proxies `/api` and `/demo` to the local Rust processes. The three SQLite files live in `/data`, which must be backed by a persistent volume. If any process exits, the launcher stops the others so the platform can restart the entire container.

This packaging is intended for a small public demo on a one-service host. It retains real HTTP communication and asynchronous work, but the services share a machine and failure domain. Use `compose.yaml` to reproduce the five-container distributed environment locally. `compose.railway.yaml` is an optional five-service Railway layout for plans with enough service and volume capacity.

## Local production smoke test

```sh
docker build -f Dockerfile.demo -t chronos:demo .
docker run --rm -p 5174:5173 -v chronos_demo_data:/data chronos:demo
```

Open `http://localhost:5174`. A second terminal can check the proxy and record a run:

```sh
curl http://localhost:5174/api/runs
curl -X POST http://localhost:5174/demo/run \
  -H 'content-type: application/json' -d '{"scenario":"normal"}'
```

## Railway

The following uses the official Railway CLI and uploads the current checkout. Set up the service before the first upload because the repository also contains the local Rust-only `Dockerfile`.

```sh
npm install -g @railway/cli
railway login
railway init --name chronos-demo
railway add --service chronos-demo \
  --variables PORT=5173 \
  --variables RAILWAY_DOCKERFILE_PATH=Dockerfile.demo
railway service link chronos-demo
railway volume add --mount-path /data
railway up --service chronos-demo
railway domain --service chronos-demo --port 5173
```

Use the generated `*.up.railway.app` URL for the dashboard. Only port 5173 should have a public domain. The Rust processes listen on 8080–8083 inside the container. The public proxy rejects direct write methods to `/api`; `/demo/run` remains available for controlled scenarios.

After deployment, verify the dashboard, `/api/runs`, all seven demo scenarios, replay cursor changes, and WebSocket updates. Restart the service and confirm recorded runs persist in the mounted volume. If the host is on a resource-limited plan, monitor usage and storage growth; this demo has no user authentication or admission control.

Railway's trial and free plans have changing usage limits. Check [Railway's current plan details](https://docs.railway.com/pricing/free-plan) before relying on the public URL long term. The single-writer SQLite engine and co-located services are not a highly available deployment.
