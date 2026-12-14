# Smartcut

**Smartcut** is a browser-based 2D sheet-nesting tool built with Rust and WebAssembly. Provide a CSV containing stock dimensions and rectangular parts, and Smartcut validates the input, searches for an optimal layout on the stock sheet, and renders the result directly in the browser.

<img width="1386" height="335" alt="Smartcut" src="https://github.com/user-attachments/assets/9210b127-b9f5-49d2-9b9a-1c5fe5f9bb37" />

Implements **Orchestrator** pattern

Visual Studio Code usage: trunk-ng serve

## Key Features

* **Automated 2D Nesting:** Fits rectangular parts onto a stock sheet with support for part rotation.
* **Smart Layout Ranking:** Evaluates and ranks candidate layouts by **largest reusable offcut size** and **estimated contour-cut segments**.
* **Non-Blocking UI:** Executes the Rust packing engine as WebAssembly inside a Web Worker so the interface stays responsive during heavy searches.
* **Visual Canvas Rendering:** Displays the generated layout on an HTML5 `<canvas>`, color-coding each part according to its palette ID.

---

## CSV Input Format

Smartcut accepts a `.csv` manifest (up to **1 MiB** and **11 data records**):

* **Comment lines:** Lines starting with `#` are treated as comments.
* **Header:** `id,width,height`
* **Stock row (`id = 0`):** Must represent the stock sheet dimensions.
* **Part rows (`id = 1`–`10`):** Unique part identifiers with their corresponding `width` and `height`.

### Example Manifests

#### Example 1: Standard Sheet (`1000 × 800`)

```csv
# Smartcut Item Manifest
# Item: 0 must be stock dimensions
# Format: id (unique identifier 0 - 10), width, height
id,width,height
0,1000,800
1,300,200
2,350,200
3,200,250
4,400,200
5,200,200
6,300,300
```

#### Example 2: Compact Sheet (`30 × 20`)

```csv
# Smartcut Item Manifest
# Item: 0 must be stock dimensions
# Format: id (unique identifier 0 - 10), width, height
id,width,height
0,30,20
1,10,10
2,10,10
3,4,5
4,9,8
5,4,7
6,10,7
7,5,16
8,11,8
9,6,7
```

---

## Technical Overview

| Component | Details | Source |
| :--- | :--- | :--- |
| **Language & Target** | Rust 2024, compiled to WebAssembly (`wasm32`) for the browser. | `Cargo.toml` |
| **Packing Engine** | Rectangle-packing search that splits free rectangles after placements, supports rotation, and uses beam search (default width `256`, search budget `100,000`) with a budget-limited feasibility fallback. | `src/nesting.rs` |
| **Browser Integration** | Uses `wasm-bindgen`, `js-sys`, and `web-sys` to connect Rust to the DOM, `FileReader`, `<canvas>`, and Web Workers. | `src/dom.rs`, `src/worker.rs` |
| **Input Handling** | Zero-dependency Rust CSV parser and validator. Limits files to **1 MiB** and accepts up to **11 data records** (1 stock sheet + up to 10 parts). | `src/utils.rs` |
| **Build & Bundling** | Managed via Cargo with Trunk build directives in `index.html` for both the main app and worker WebAssembly binaries. | `Cargo.toml`, `index.html` |
| **Testing** | Unit tests covering CSV validation, packing, rotation, search-budget behavior, and free-rectangle pruning (`14` passing tests via `cargo test`). | `src/` |

---

## Architecture Summary

1. **Input & Validation (`utils.rs`):** Reads the uploaded CSV (up to 1 MiB / 11 records) and validates stock and part dimensions.
2. **Worker Execution (`worker.rs` & `nesting.rs`):** Offloads beam-search packing to a dedicated Web Worker to keep the main thread free.
3. **Rendering (`dom.rs`):** Receives the ranked layout from the worker and draws the nested parts onto the canvas.
