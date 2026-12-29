# Coming from Landfall 0.1

Landfall 0.1.2 to 0.1.4 reached the server through a Cloudflare Tunnel. Newer versions don't
need one.

## What happens by itself

The first time you run `landfall-server start` after updating, it stops and
removes the old server and tunnel, and tells you so.

## What you can delete

- **In your Cloudflare account:** the tunnel and its lock.
- **In Claude's cloud settings:** the network secret you added.
