use std::collections::HashMap;
use wasm_bindgen::closure::Closure;
use web_sys::{
    CanvasRenderingContext2d, Element, ErrorEvent, Event, HtmlCanvasElement, HtmlInputElement,
    MessageEvent, Worker,
};

#[derive(Copy, PartialEq, Debug, Clone)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub color: i32,
}

impl Rect {
    pub fn right(&self) -> i32 {
        self.x + self.width
    }

    pub fn bottom(&self) -> i32 {
        self.y + self.height
    }

    // Check if two rectangles overlap
    pub fn intersects(&self, other: &Rect) -> bool {
        self.x < other.right()
            && self.right() > other.x
            && self.y < other.bottom()
            && self.bottom() > other.y
    }
}

#[derive(Clone, Copy, Debug)]
pub struct FreeRect {
    pub rect: Rect,
}

impl FreeRect {
    /// Splits this free rectangle against a newly placed rectangle.
    /// Returns a vector of newly created smaller free rectangles.
    pub fn split(&self, used: &Rect) -> Vec<FreeRect> {
        let mut new_free_rects = Vec::new();

        if !self.rect.intersects(used) {
            // No intersection, return original free rect unchanged
            return vec![*self];
        }

        let f = self.rect;

        // 1. Left rect (if there is space to the left of the used rect)
        if used.x > f.x {
            new_free_rects.push(FreeRect {
                rect: Rect {
                    x: f.x,
                    y: f.y,
                    width: used.x - f.x,
                    height: f.height,
                    color: f.color,
                },
            });
        }

        // 2. Right rect (if there is space to the right of the used rect)
        if used.right() < f.right() {
            new_free_rects.push(FreeRect {
                rect: Rect {
                    x: used.right(),
                    y: f.y,
                    width: f.right() - used.right(),
                    height: f.height,
                    color: f.color,
                },
            });
        }

        // 3. Top rect (if there is space above the used rect)
        if used.y > f.y {
            new_free_rects.push(FreeRect {
                rect: Rect {
                    x: f.x,
                    y: f.y,
                    width: f.width,
                    height: used.y - f.y,
                    color: f.color,
                },
            });
        }

        // 4. Bottom rect (if there is space below the used rect)
        if used.bottom() < f.bottom() {
            new_free_rects.push(FreeRect {
                rect: Rect {
                    x: f.x,
                    y: used.bottom(),
                    width: f.width,
                    height: f.bottom() - used.bottom(),
                    color: f.color,
                },
            });
        }

        new_free_rects
    }

    /// Evaluate how well an item fits into this free rect.
    /// Returns Some((placed_rect, score, rotated)) if it fits, None otherwise.
    pub fn evaluate_fit(
        &self,
        item_w: i32,
        item_h: i32,
        allow_rotation: bool,
    ) -> Option<(Rect, i32, bool)> {
        let f = self.rect;
        let mut best_fit = None;

        // Try standard orientation
        if item_w <= f.width && item_h <= f.height {
            let leftover_w = f.width - item_w;
            let leftover_h = f.height - item_h;
            // Short side fit score: min of the remaining horizontal or vertical gap
            let score = leftover_w.min(leftover_h);

            best_fit = Some((
                Rect {
                    x: f.x,
                    y: f.y,
                    width: item_w,
                    height: item_h,
                    color: f.color,
                },
                score,
                false, // not rotated
            ));
        }

        // Try rotated orientation (if allowed and dimensions differ)
        if allow_rotation && item_w != item_h && item_h <= f.width && item_w <= f.height {
            let leftover_w = f.width - item_h;
            let leftover_h = f.height - item_w;
            let score = leftover_w.min(leftover_h);

            // If rotation gives a better (lower) score or nothing was found yet
            if best_fit.map_or(true, |(_, current_score, _)| score < current_score) {
                best_fit = Some((
                    Rect {
                        x: f.x,
                        y: f.y,
                        width: item_h,
                        height: item_w,
                        color: f.color,
                    },
                    score,
                    true, // rotated
                ));
            }
        }

        best_fit
    }
}

pub struct ViewportTransform {
    pub scale: f64,
    pub offset_x: f64,
    pub offset_y: f64,
}

impl ViewportTransform {
    pub fn new(stock_w: f64, stock_h: f64, display_w: f64, display_h: f64, padding: f64) -> Self {
        // Available space inside padding
        let avail_w = (display_w - (padding * 2.0)).max(1.0);
        let avail_h = (display_h - (padding * 2.0)).max(1.0);

        // Uniform scale factor to fit the stock sheet inside the viewport without distortion
        let scale_x = avail_w / stock_w;
        let scale_y = avail_h / stock_h;
        let scale = scale_x.min(scale_y);

        // Center the stock sheet within the available viewport area
        let rendered_w = stock_w * scale;
        let rendered_h = stock_h * scale;
        let offset_x = padding + (avail_w - rendered_w) / 2.0;
        let offset_y = padding + (avail_h - rendered_h) / 2.0;

        Self {
            scale,
            offset_x,
            offset_y,
        }
    }

    /// Transforms model coordinates and dimensions (stock or part rect) into canvas screen pixels
    pub fn transform_rect(&self, x: i32, y: i32, w: i32, h: i32) -> (f64, f64, f64, f64) {
        let rx = self.offset_x + (x as f64 * self.scale);
        let ry = self.offset_y + (y as f64 * self.scale);
        let rw = w as f64 * self.scale;
        let rh = h as f64 * self.scale;
        (rx, ry, rw, rh)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Item {
    pub id: u32,
    pub width: u32,
    pub height: u32,
    pub color: u32,
}

/// Strongly typed placement output replacing raw `(i32, i32, i32, i32, &str)` tuples.
#[derive(Debug, Clone)]
pub struct PlacedRect {
    pub id: u32,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub hex_color: String,
}

#[derive(Debug, Clone, Default)]
pub struct NestingState {
    pub stock_width: u32,
    pub stock_height: u32,
    pub parts: Vec<Item>,
    pub placed_rects: Vec<PlacedRect>,
}

pub(super) struct WorkerPackingResult {
    pub(super) largest_offcut_area: u128,
    pub(super) contour_cut_count: usize,
    pub(super) search_steps: usize,
    pub(super) search_budget: usize,
    pub(super) search_budget_exhausted: bool,
    pub(super) placed_rects: Vec<PlacedRect>,
}

/// Central coordinator managing DOM handles, async FileReader events, validation, layout, and rendering.
pub struct SmartcutOrchestrator {
    pub(super) file_input: HtmlInputElement,
    pub(super) canvas: HtmlCanvasElement,
    pub(super) ctx: CanvasRenderingContext2d,
    pub(super) log_buffer: Option<Element>,
    pub(super) palette: HashMap<u32, u32>,
    pub(super) state: NestingState,
    pub(super) file_read_generation: u64,
    pub(super) worker: Option<Worker>,
    pub(super) worker_onmessage: Option<Closure<dyn FnMut(MessageEvent)>>,
    pub(super) worker_onerror: Option<Closure<dyn FnMut(ErrorEvent)>>,
    pub(super) resize_frame_callback: Option<Closure<dyn FnMut(f64)>>,
    pub(super) resize_frame_pending: bool,
    pub(super) _listeners: Vec<Closure<dyn FnMut(Event)>>,
}

pub struct PackingResult {
    pub placed_rects: Vec<PlacedRect>,
    pub largest_offcut_area: u128,
    pub contour_cut_count: usize,
    pub search_steps: usize,
    pub search_budget: usize,
    pub search_budget_exhausted: bool,
}

pub(super) struct SearchBudget {
    pub(super) limit: usize,
    pub(super) explored: usize,
}