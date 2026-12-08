
use crate::structs_enums::{
    Item, NestingState, SmartcutOrchestrator, ViewportTransform, WorkerPackingResult,
};
use js_sys::Array;
use std::cell::RefCell;
use std::rc::Rc;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use web_sys::{
    CanvasRenderingContext2d, ErrorEvent, Event, FileReader, HtmlCanvasElement, HtmlInputElement,
    MessageEvent, Url, Worker, console, window,
};

#[cfg(not(feature = "worker"))]
pub fn start() -> Result<(), JsValue> {
    // Store the orchestrator in thread-local storage if you want external JS/Rust callbacks
    // to access it later without leaking memory.
    let orchestrator = SmartcutOrchestrator::bootstrap()?;
    std::mem::forget(orchestrator);
    Ok(())
}

impl SmartcutOrchestrator {
    /// Initializes DOM references, clears console/UI state, and wires top-level event handlers.
    pub fn bootstrap() -> Result<Rc<RefCell<Self>>, JsValue> {
        console_error_panic_hook::set_once();
        Self::clear_console()?;

        let window = window().ok_or_else(|| JsValue::from_str("No global window exists"))?;
        let document = window
            .document()
            .ok_or_else(|| JsValue::from_str("No document exists"))?;
        let palette = Self::load_palette(&document)?;

        let file_input = document
            .get_element_by_id("csvFileInput")
            .ok_or_else(|| JsValue::from_str("Element 'csvFileInput' not found"))?
            .dyn_into::<HtmlInputElement>()?;

        let canvas = document
            .get_element_by_id("myCanvas")
            .ok_or_else(|| JsValue::from_str("Canvas 'myCanvas' not found"))?
            .dyn_into::<HtmlCanvasElement>()?;

        let ctx = canvas
            .get_context("2d")?
            .ok_or_else(|| JsValue::from_str("Failed to get 2D context"))?
            .dyn_into::<CanvasRenderingContext2d>()?;

        let log_buffer = document.get_element_by_id("wasm-log-buffer");

        let orchestrator = Rc::new(RefCell::new(Self {
            file_input,
            canvas,
            ctx,
            log_buffer,
            palette,
            state: NestingState::default(),
            file_read_generation: 0,
            worker: None,
            worker_onmessage: None,
            worker_onerror: None,
            resize_frame_callback: None,
            resize_frame_pending: false,
            _listeners: Vec::new(),
        }));

        Self::bind_events(&orchestrator)?;

        {
            let orch = orchestrator.borrow();
            orch.log("Smartcut Wasm initialized.");
            orch.log("Smartcut Wasm initialized and listening for CSV files");
        }

        Ok(orchestrator)
    }

    /// Binds flat DOM listeners that route straight back to orchestrator methods.
    fn bind_events(orchestrator: &Rc<RefCell<Self>>) -> Result<(), JsValue> {
        // Clear the input value on click (before the OS dialog opens) so re-selecting
        // the same edited file triggers `change`, while keeping the filename visible afterward.
        let on_click = Closure::wrap(Box::new(move |event: Event| {
            if let Some(target) = event.target()
                && let Ok(input) = target.dyn_into::<HtmlInputElement>()
            {
                input.set_value("");
            }
        }) as Box<dyn FnMut(Event)>);

        let orch_weak = Rc::downgrade(orchestrator);

        let on_change = Closure::wrap(Box::new(move |event: Event| {
            if let Some(orch_rc) = orch_weak.upgrade() {
                orch_rc.borrow_mut().on_file_selected(&orch_rc, &event);
            }
        }) as Box<dyn FnMut(Event)>);

        {
            let mut orch = orchestrator.borrow_mut();
            orch.file_input
                .add_event_listener_with_callback("click", on_click.as_ref().unchecked_ref())?;
            orch._listeners.push(on_click);
            orch.file_input
                .add_event_listener_with_callback("change", on_change.as_ref().unchecked_ref())?;
            orch._listeners.push(on_change);
        }

        let frame_weak = Rc::downgrade(orchestrator);
        let on_frame = Closure::wrap(Box::new(move |_timestamp: f64| {
            if let Some(orch_rc) = frame_weak.upgrade() {
                let mut orchestrator = orch_rc.borrow_mut();
                orchestrator.resize_frame_pending = false;
                if orchestrator.state.stock_width > 0
                    && orchestrator.state.stock_height > 0
                    && let Err(error) = orchestrator.render_nesting_layout()
                {
                    orchestrator.log_error(&format!("Failed to resize nesting layout: {error:?}"));
                }
            }
        }) as Box<dyn FnMut(f64)>);
        orchestrator.borrow_mut().resize_frame_callback = Some(on_frame);

        let resize_weak = Rc::downgrade(orchestrator);
        let on_resize = Closure::wrap(Box::new(move |_event: Event| {
            if let Some(orch_rc) = resize_weak.upgrade() {
                let mut orchestrator = orch_rc.borrow_mut();
                if orchestrator.resize_frame_pending {
                    return;
                }
                let Some(callback) = orchestrator.resize_frame_callback.as_ref() else {
                    orchestrator
                        .log_error("Unable to schedule canvas resize: callback unavailable");
                    return;
                };
                let result = window()
                    .ok_or_else(|| JsValue::from_str("No global window exists"))
                    .and_then(|window| {
                        window.request_animation_frame(callback.as_ref().unchecked_ref())
                    });
                match result {
                    Ok(_) => orchestrator.resize_frame_pending = true,
                    Err(error) => orchestrator
                        .log_error(&format!("Unable to schedule canvas resize: {error:?}")),
                }
            }
        }) as Box<dyn FnMut(Event)>);

        {
            let mut orch = orchestrator.borrow_mut();
            window()
                .ok_or_else(|| JsValue::from_str("No global window exists"))?
                .add_event_listener_with_callback("resize", on_resize.as_ref().unchecked_ref())?;
            orch._listeners.push(on_resize);
        }

        Ok(())
    }

    /// Step 1: Handles `<input type="file">` change event and dispatches async `FileReader`.
    fn on_file_selected(&mut self, self_rc: &Rc<RefCell<Self>>, event: &Event) {
        let Some(file) = Self::extract_file_from_event(event) else {
            return;
        };

        self.file_read_generation = self.file_read_generation.wrapping_add(1);
        let generation = self.file_read_generation;
        self.cancel_worker();

        self.clear_log_buffer();
        self.clear_canvas();
        self.state = NestingState::default();

        let file_size = js_sys::Reflect::get(&file, &JsValue::from_str("size"))
            .map_err(|error| format!("Error: Unable to inspect selected file size: {error:?}"))
            .and_then(|size| {
                size.as_f64()
                    .ok_or_else(|| "Error: Selected file size is unavailable".to_string())
            });
        if let Err(error) = file_size.and_then(Self::validate_csv_file_size) {
            self.log_error(&error);
            return;
        }

        let Ok(reader) = FileReader::new() else {
            self.log_error("Error: Unable to instantiate FileReader");
            return;
        };

        let reader_for_load = reader.clone();
        let on_load_weak = Rc::downgrade(self_rc);

        let on_load = Closure::once(move |_event: Event| {
            Self::clear_file_reader_handlers(&reader_for_load);
            if let Some(orch_rc) = on_load_weak.upgrade() {
                let mut orchestrator = orch_rc.borrow_mut();
                if orchestrator.file_read_generation == generation {
                    orchestrator.on_file_loaded(&orch_rc, &reader_for_load, generation);
                }
            }
        })
        .into_js_value();

        reader.set_onload(Some(on_load.unchecked_ref()));

        let reader_for_error = reader.clone();
        let on_error_weak = Rc::downgrade(self_rc);
        let on_error = Closure::once(move |_event: Event| {
            Self::clear_file_reader_handlers(&reader_for_error);
            if let Some(orch_rc) = on_error_weak.upgrade() {
                let orchestrator = orch_rc.borrow();
                if orchestrator.file_read_generation == generation {
                    orchestrator.log_error("Error: Failed to read selected file");
                }
            }
        })
        .into_js_value();

        reader.set_onerror(Some(on_error.unchecked_ref()));

        let reader_for_abort = reader.clone();
        let on_abort_weak = Rc::downgrade(self_rc);
        let on_abort = Closure::once(move |_event: Event| {
            Self::clear_file_reader_handlers(&reader_for_abort);
            if let Some(orch_rc) = on_abort_weak.upgrade() {
                let orchestrator = orch_rc.borrow();
                if orchestrator.file_read_generation == generation {
                    orchestrator.log_error("Error: Reading selected file was aborted");
                }
            }
        })
        .into_js_value();

        reader.set_onabort(Some(on_abort.unchecked_ref()));

        if let Err(err) = Self::read_file_as_text(&reader, &file) {
            Self::clear_file_reader_handlers(&reader);
            self.log_error(&format!(
                "Error: Unable to start reading selected file: {:?}",
                err
            ));
        }
    }

    /// Parses and validates loaded CSV data before dispatching packing to a worker.
    fn on_file_loaded(
        &mut self,
        self_rc: &Rc<RefCell<Self>>,
        reader: &FileReader,
        generation: u64,
    ) {
        let items = match self.parse_csv(reader) {
            Ok(parsed) => parsed,
            Err(err) => {
                self.log_error(&err);
                return;
            }
        };

        if let Err(err) = self.validate_items(&items) {
            self.log_error(&err);
            return;
        }

        if let Err(err) = self.dispatch_layout(self_rc, items, generation) {
            self.log_error(&err);
        }
    }

    /// Dispatches packing to a fresh worker so each new selection can cancel prior work.
    fn dispatch_layout(
        &mut self,
        self_rc: &Rc<RefCell<Self>>,
        all_items: Vec<Item>,
        generation: u64,
    ) -> Result<(), String> {
        let (stock_width, stock_height) = all_items
            .iter()
            .find(|item| item.id == 0)
            .map(|item| (item.width, item.height))
            .ok_or_else(|| {
                "Error -> Item with ID 0 is missing (stock dimensions not known)".to_string()
            })?;

        let parts: Vec<Item> = all_items.into_iter().filter(|item| item.id != 0).collect();
        self.state = NestingState {
            stock_width,
            stock_height,
            parts,
            placed_rects: Vec::new(),
        };

        let worker_url = {
            let document = window()
                .and_then(|window| window.document())
                .ok_or_else(|| {
                    "Error: Unable to access document to start packing worker".to_string()
                })?;
            let base_uri = document
                .base_uri()
                .map_err(|error| {
                    format!("Error: Unable to read app base URL for packing worker: {error:?}")
                })?
                .ok_or_else(|| "Error: App base URL is unavailable".to_string())?;
            Url::new_with_base("worker_bootstrap.js", &base_uri)
                .map_err(|error| format!("Error: Unable to resolve packing worker URL: {error:?}"))?
                .href()
        };
        let worker = Worker::new(&worker_url)
            .map_err(|error| format!("Error: Unable to start packing worker: {error:?}"))?;

        let request = Self::build_worker_request(
            generation,
            stock_width,
            stock_height,
            &self.state.parts,
        );
        let worker_for_ready = worker.clone();
        let orchestrator_weak = Rc::downgrade(self_rc);
        let onmessage = Closure::wrap(Box::new(move |event: MessageEvent| {
            let Some(orchestrator_rc) = orchestrator_weak.upgrade() else {
                return;
            };
            let mut orchestrator = orchestrator_rc.borrow_mut();
            if orchestrator.file_read_generation != generation {
                return;
            }

            let data = event.data();
            if Array::is_array(&data) {
                let message = Array::from(&data);
                if message.length() == 0 {
                    if let Err(error) = worker_for_ready.post_message(&request) {
                        orchestrator.fail_worker(
                            generation,
                            format!("Error: Unable to send packing request to worker: {error:?}"),
                        );
                    }
                    return;
                }
            }

            orchestrator.handle_worker_result(generation, data);
        }) as Box<dyn FnMut(MessageEvent)>);
        worker.set_onmessage(Some(onmessage.as_ref().unchecked_ref()));

        let orchestrator_weak = Rc::downgrade(self_rc);
        let onerror = Closure::wrap(Box::new(move |event: ErrorEvent| {
            if let Some(orchestrator_rc) = orchestrator_weak.upgrade() {
                let mut orchestrator = orchestrator_rc.borrow_mut();
                if orchestrator.file_read_generation == generation {
                    let message = event.message();
                    orchestrator.fail_worker(
                        generation,
                        format!("Error: Packing worker failed: {message}"),
                    );
                }
            }
        }) as Box<dyn FnMut(ErrorEvent)>);
        worker.set_onerror(Some(onerror.as_ref().unchecked_ref()));

        self.worker = Some(worker);
        self.worker_onmessage = Some(onmessage);
        self.worker_onerror = Some(onerror);
        Ok(())
    }

    fn build_worker_request(
        generation: u64,
        stock_width: u32,
        stock_height: u32,
        parts: &[Item],
    ) -> JsValue {
        let request = Array::new();
        request.push(&JsValue::from_f64(generation as f64));
        request.push(&JsValue::from_f64(stock_width as f64));
        request.push(&JsValue::from_f64(stock_height as f64));
        let items = Array::new();
        for item in parts {
            let values = Array::new();
            values.push(&JsValue::from_f64(item.id as f64));
            values.push(&JsValue::from_f64(item.width as f64));
            values.push(&JsValue::from_f64(item.height as f64));
            values.push(&JsValue::from_f64(item.color as f64));
            items.push(&values);
        }
        request.push(&items);
        request.into()
    }

    fn handle_worker_result(&mut self, generation: u64, data: JsValue) {
        if self.file_read_generation != generation {
            return;
        }
        let result = Self::parse_worker_result(data, generation);
        match result {
            Ok(WorkerPackingResult {
                largest_offcut_area,
                contour_cut_count,
                search_steps,
                search_budget,
                search_budget_exhausted,
                placed_rects,
            }) => {
                self.stop_active_worker();
                self.log(&format!(
                    "Nesting search explored {} of {} candidate placements",
                    search_steps, search_budget
                ));
                if search_budget_exhausted {
                    self.log(
                        "Warning: Search budget reached; showing the best complete layout found so far. Optimization may be incomplete.",
                    );
                }
                self.log(&format!(
                    "Largest reusable offcut: {} square units",
                    largest_offcut_area
                ));
                self.log(&format!(
                    "Estimated contour cut segments: {}",
                    contour_cut_count
                ));
                self.state.placed_rects = placed_rects;

                if let Err(error) = self.render_nesting_layout() {
                    self.log_error(&format!("Failed to render nesting layout: {error:?}"));
                    return;
                }
                for item in &self.state.parts {
                    self.log(&format!(
                        "Rendered item id: {}, w: {}, h: {}, color: #{:06x}",
                        item.id,
                        item.width,
                        item.height,
                        item.color & 0x00ff_ffff
                    ));
                }
            }
            Err(error) => self.fail_worker(generation, error),
        }
    }

    fn fail_worker(&mut self, generation: u64, error: String) {
        if self.file_read_generation == generation {
            self.stop_active_worker();
            self.log_error(&error);
        }
    }

    fn stop_active_worker(&mut self) {
        if let Some(worker) = self.worker.take() {
            worker.set_onmessage(None);
            worker.set_onerror(None);
            worker.terminate();
        }
    }

    fn cancel_worker(&mut self) {
        self.stop_active_worker();
        self.worker_onmessage = None;
        self.worker_onerror = None;
    }

    /// Renders the stock boundary and placed rectangles onto the High-DPI HTML5 canvas.
    pub fn render_nesting_layout(&self) -> Result<(), JsValue> {
        if self.state.stock_width == 0 || self.state.stock_height == 0 {
            return Ok(());
        }

        let dpr = window().map(|w| w.device_pixel_ratio()).unwrap_or(1.0);

        let display_width = self.canvas.client_width() as f64;
        let display_height = self.canvas.client_height() as f64;

        let target_buffer_w = (display_width * dpr) as u32;
        let target_buffer_h = (display_height * dpr) as u32;

        if self.canvas.width() != target_buffer_w {
            self.canvas.set_width(target_buffer_w);
        }
        if self.canvas.height() != target_buffer_h {
            self.canvas.set_height(target_buffer_h);
        }

        self.ctx.set_transform(1.0, 0.0, 0.0, 1.0, 0.0, 0.0)?;
        self.ctx.scale(dpr, dpr)?;

        // Clear viewport background
        self.ctx.set_fill_style_str("#ffffff");
        self.ctx.fill_rect(0.0, 0.0, display_width, display_height);

        let stock_w = self.state.stock_width as i32;
        let stock_h = self.state.stock_height as i32;

        let transform = ViewportTransform::new(
            stock_w as f64,
            stock_h as f64,
            display_width,
            display_height,
            35.0 / 3.0,
        );

        // Snap edges in physical device pixels so 1px lines stay crisp across any DPR (1.0x, 1.25x, 1.5x, 2.0x)
        let snap = |v: f64| ((v * dpr).round() + 0.5) / dpr;
        let line_width = 1.0 / dpr;

        // Stock sheet boundary
        let (sx, sy, sw, sh) = transform.transform_rect(0, 0, stock_w, stock_h);
        let sx0 = snap(sx);
        let sy0 = snap(sy);
        let sx1 = snap(sx + sw);
        let sy1 = snap(sy + sh);
        self.ctx.set_stroke_style_str("#ff0000");
        self.ctx.set_line_width(line_width);
        self.ctx
            .stroke_rect(sx0, sy0, (sx1 - sx0).max(0.0), (sy1 - sy0).max(0.0));

        // Hoist stroke style and line width once before iterating placed rectangles
        self.ctx.set_stroke_style_str("#1e293b");
        self.ctx.set_line_width(line_width);

        for rect in &self.state.placed_rects {
            let (rx, ry, rw, rh) =
                transform.transform_rect(rect.x, rect.y, rect.width, rect.height);

            self.ctx.set_fill_style_str(&rect.hex_color);
            self.ctx.fill_rect(rx, ry, rw, rh);

            let rx0 = snap(rx);
            let ry0 = snap(ry);
            let rx1 = snap(rx + rw);
            let ry1 = snap(ry + rh);
            self.ctx
                .stroke_rect(rx0, ry0, (rx1 - rx0).max(0.0), (ry1 - ry0).max(0.0));
        }

        Ok(())
    }

    pub fn resize_and_style_canvas(&self, width: u32, height: u32) -> Result<(), JsValue> {
        self.canvas.set_width(width);
        self.canvas.set_height(height);
        self.canvas.style().set_property("width", "100%")?;
        self.canvas.style().set_property("height", "auto")?;
        self.canvas.style().set_property("aspect-ratio", "3 / 2")?;
        self.canvas.style().set_property("border", "3px solid #3b82f6")?;
        self.canvas
            .style()
            .set_property("background-color", "#ffffff")?;
        Ok(())
    }

    pub fn clear_canvas(&self) {
        self.ctx.clear_rect(
            0.0,
            0.0,
            self.canvas.width().into(),
            self.canvas.height().into(),
        );
    }

    pub fn log(&self, message: &str) {
        console::log_1(&JsValue::from_str(message));
        self.append_to_ui_buffer(message, "#888888");
    }

    pub fn log_error(&self, message: &str) {
        console::error_1(&JsValue::from_str(message));
        self.append_to_ui_buffer(message, "#ef4444");
    }

    fn append_to_ui_buffer(&self, message: &str, color: &str) {
        let Some(buffer) = &self.log_buffer else {
            return;
        };
        let Some(document) = window().and_then(|w| w.document()) else {
            return;
        };
        let Ok(line) = document.create_element("div") else {
            return;
        };

        line.set_text_content(Some(message));
        let _ = line.set_attribute(
            "style",
            &format!(
                "font-family: monospace; font-size: 11px; color: {}; white-space: pre-wrap; padding: 1px 0;",
                color
            ),
        );
        let _ = buffer.append_child(&line);
        buffer.set_scroll_top(buffer.scroll_height());
    }

    pub fn clear_log_buffer(&self) {
        if let Some(buffer) = &self.log_buffer {
            buffer.set_inner_html("");
        }
        self.log("Smartcut Wasm initialized and listening for CSV files");
    }

    fn clear_console() -> Result<(), JsValue> {
        let window = window().ok_or_else(|| JsValue::from_str("No global window"))?;
        let console_obj = js_sys::Reflect::get(&window, &JsValue::from_str("console"))?;
        let clear_method = js_sys::Reflect::get(&console_obj, &JsValue::from_str("clear"))?
            .dyn_into::<js_sys::Function>()?;
        clear_method.call0(&console_obj)?;
        Ok(())
    }

    fn extract_file_from_event(event: &Event) -> Option<JsValue> {
        let input: HtmlInputElement = event.target()?.dyn_into().ok()?;
        let files = js_sys::Reflect::get(input.as_ref(), &JsValue::from_str("files")).ok()?;
        if files.is_null() || files.is_undefined() {
            return None;
        }
        js_sys::Reflect::get(&files, &JsValue::from_f64(0.0)).ok()
    }

    fn clear_file_reader_handlers(reader: &FileReader) {
        reader.set_onload(None);
        reader.set_onerror(None);
        reader.set_onabort(None);
    }

    fn read_file_as_text(reader: &FileReader, file: &JsValue) -> Result<(), JsValue> {
        let method = js_sys::Reflect::get(reader.as_ref(), &JsValue::from_str("readAsText"))?
            .dyn_into::<js_sys::Function>()?;
        method.call1(reader.as_ref(), file)?;
        Ok(())
    }
}