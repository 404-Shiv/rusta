# RUSTA Web Frontend (`web/`)

The RUSTA web report UI is separated into three plain, dependency-free files so you can edit layout, styling, and behavior directly in any editor:

- `web/index.html` — Document structure and section tabs
- `web/styles.css` — Minimalist editorial typography, paper/ink tokens (`:root`), and print layout
- `web/app.js` — Client-side data rendering, SVG figures, filtering, and live CSV upload (`POST /api/analyze`)

## Live Editing Workflow (`--dev` mode)

Run RUSTA with `--dev` to serve files directly from `web/` on disk instead of the compiled-in assets:

```bash
cargo run -- serve examples/sample.csv --dev --port 8080
```

Edit `web/styles.css`, `web/index.html`, or `web/app.js`, then refresh `http://127.0.0.1:8080` in your browser—no Rust recompilation required.

When you are happy with your changes, rebuild the Rust binary (`cargo build --release`) so the updated `web/` files are embedded into the standalone executable via `include_str!`.
