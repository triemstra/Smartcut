use crate::structs_enums::{Item, PlacedRect, SmartcutOrchestrator, WorkerPackingResult};
use js_sys::Array;
use std::collections::{HashMap, HashSet};
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{FileReader, HtmlElement};

pub(super) const MAX_CSV_FILE_SIZE_BYTES: u64 = 1_048_576;
pub(super) const MAX_CSV_DATA_RECORDS: usize = 11;

impl SmartcutOrchestrator {
    /// Parses CSV dimensions and assigns colors from the ID-keyed color bar palette.
    pub(super) fn parse_csv(&self, reader: &FileReader) -> Result<Vec<Item>, String> {
        let result = reader
            .result()
            .map_err(|_| "Error: Failed to get result from FileReader".to_string())?;

        let file_contents = result
            .as_string()
            .ok_or_else(|| "Error: FileReader result is not a valid string".to_string())?;

        Self::parse_csv_contents(&file_contents, &self.palette)
    }

    pub(super) fn parse_csv_contents(
        file_contents: &str,
        palette: &HashMap<u32, u32>,
    ) -> Result<Vec<Item>, String> {
        let mut items = Vec::with_capacity(MAX_CSV_DATA_RECORDS);
        let mut seen_ids = HashSet::with_capacity(MAX_CSV_DATA_RECORDS);
        let file_contents = file_contents.strip_prefix('\u{feff}').unwrap_or(file_contents);

        for (line_num, line) in file_contents.lines().enumerate() {
            let trimmed = line.trim();
            let first_col = trimmed.split(',').next().unwrap_or("").trim();
            if trimmed.is_empty()
                || trimmed.starts_with('#')
                || first_col.eq_ignore_ascii_case("id")
            {
                continue;
            }
            if items.len() == MAX_CSV_DATA_RECORDS {
                return Err(format!(
                    "Error -> Line {}: Maximum of {} data records exceeded",
                    line_num + 1,
                    MAX_CSV_DATA_RECORDS
                ));
            }

            let fields: Vec<&str> = trimmed.split(',').collect();
            if fields.len() < 3 {
                return Err(format!(
                    "Error -> Line {}: Invalid format, expected at least 3 fields",
                    line_num + 1
                ));
            }

            let id = fields[0]
                .trim()
                .parse::<u32>()
                .map_err(|_| format!("Error -> Line {}: Invalid id format", line_num + 1))?;
            if id > 10 {
                return Err(format!(
                    "Error -> Line {}: ID {} is out of range (must be 0-10)",
                    line_num + 1,
                    id
                ));
            }
            if !seen_ids.insert(id) {
                return Err(format!(
                    "Error -> Line {}: Duplicate ID {} found",
                    line_num + 1,
                    id
                ));
            }

            let width = fields[1]
                .trim()
                .parse::<u32>()
                .map_err(|_| format!("Error -> Line {}: Invalid width format", line_num + 1))?;

            let height = fields[2]
                .trim()
                .parse::<u32>()
                .map_err(|_| format!("Error -> Line {}: Invalid height format", line_num + 1))?;

            let color = if id == 0 {
                0xFFFFFF
            } else {
                palette.get(&id).copied().ok_or_else(|| {
                    format!(
                        "Error -> Line {}: ID {} has no color-bar palette entry",
                        line_num + 1,
                        id
                    )
                })?
            };

            items.push(Item {
                id,
                width,
                height,
                color,
            });
        }

        Ok(items)
    }

    pub(super) fn validate_csv_file_size(file_size_bytes: f64) -> Result<(), String> {
        if !file_size_bytes.is_finite() || file_size_bytes < 0.0 {
            return Err("Error: Selected file has an invalid size".to_string());
        }
        if file_size_bytes > MAX_CSV_FILE_SIZE_BYTES as f64 {
            return Err(format!(
                "Error: Selected CSV exceeds the maximum size of {} bytes",
                MAX_CSV_FILE_SIZE_BYTES
            ));
        }
        Ok(())
    }

    pub(super) fn load_palette(document: &web_sys::Document) -> Result<HashMap<u32, u32>, JsValue> {
        (1..=10)
            .map(|id| {
                let element = document
                    .get_element_by_id(&format!("palette-color-{id}"))
                    .ok_or_else(|| {
                        JsValue::from_str(&format!(
                            "Palette swatch for item ID {id} was not found"
                        ))
                    })?
                    .dyn_into::<HtmlElement>()?;
                let css_color = element.style().get_property_value("--palette-color")?;
                let color = Self::parse_palette_color(&css_color).ok_or_else(|| {
                    JsValue::from_str(&format!(
                        "Palette swatch for item ID {id} has an invalid --palette-color"
                    ))
                })?;
                Ok((id, color))
            })
            .collect()
    }

    pub(super) fn parse_palette_color(value: &str) -> Option<u32> {
        let hex = value.trim().strip_prefix('#')?;
        if hex.len() != 6 {
            return None;
        }
        u32::from_str_radix(hex, 16).ok()
    }

    /// Enforces all Smartcut business rules (unique IDs 0..=10, stock presence, area & aspect bounds).
    pub(super) fn validate_items(&self, items: &[Item]) -> Result<(), String> {
        let (stock_width, stock_height, stock_area, rects_area) =
            Self::validate_item_data(items)?;

        self.log(&format!(
            "Stock dimensions: {} x {}",
            stock_width, stock_height
        ));
        self.log(&format!("Stock Area: {}", stock_area));
        self.log(&format!("Total Rects Area: {}", rects_area));
        self.log(&format!(
            "Stock Remaining Area: {}\n\n",
            stock_area - rects_area
        ));
        self.log("Validated, ready for nesting...\n\n");
        Ok(())
    }

    pub(super) fn validate_item_data(
        items: &[Item],
    ) -> Result<(u32, u32, u128, u128), String> {
        let mut seen_ids = HashSet::new();
        let mut stock_item: Option<&Item> = None;

        for (index, item) in items.iter().enumerate() {
            if item.id > 10 {
                return Err(format!(
                    "Error -> Item index {}: ID {} is out of range (must be 0-10)",
                    index, item.id
                ));
            }
            if !seen_ids.insert(item.id) {
                return Err(format!(
                    "Error -> Item index {}: Duplicate ID {} found",
                    index, item.id
                ));
            }
            if item.id == 0 {
                stock_item = Some(item);
            }
        }

        let stock = stock_item.ok_or_else(|| {
            "Error -> Item with ID 0 is missing (stock dimensions not known)".to_string()
        })?;

        if stock.width == 0 || stock.height == 0 {
            return Err("Error -> Stock dimensions must be greater than zero".to_string());
        }
        if stock.width > i32::MAX as u32 || stock.height > i32::MAX as u32 {
            return Err(
                "Error -> Stock dimensions exceed the supported coordinate range".to_string(),
            );
        }

        if !items.iter().any(|i| i.id != 0) {
            return Err("Error: No rectangle items found in CSV".to_string());
        }

        let stock_area = u128::from(stock.width) * u128::from(stock.height);
        let rects_area: u128 = items
            .iter()
            .filter(|i| i.id != 0)
            .map(|i| u128::from(i.width) * u128::from(i.height))
            .sum();

        if stock_area < rects_area {
            return Err(format!(
                "Error -> Total stock area ({}) is smaller than required area ({}).",
                stock_area, rects_area
            ));
        }

        let min_w = (stock.width as f64 * 0.15).round() as u32;
        let min_h = (stock.height as f64 * 0.15).round() as u32;
        let max_aspect_ratio = 3.2;
        let max_area_spread_ratio = 5;
        let mut min_area = u128::MAX;
        let mut max_area = 0u128;

        for (index, item) in items.iter().enumerate().filter(|(_, i)| i.id != 0) {
            if item.width == 0 || item.height == 0 {
                return Err(format!(
                    "Error -> Item index {} (ID {}): dimensions must be greater than zero",
                    index, item.id
                ));
            }

            let fits_without_rotation = item.width <= stock.width && item.height <= stock.height;
            let fits_with_rotation = item.height <= stock.width && item.width <= stock.height;
            if !fits_without_rotation && !fits_with_rotation {
                return Err(format!(
                    "Error -> Item index {}: Rectangle dimensions ({}x{}) exceed stock dimensions ({}x{})",
                    index, item.width, item.height, stock.width, stock.height
                ));
            }

            let meets_minimum_without_rotation = item.width >= min_w && item.height >= min_h;
            let meets_minimum_with_rotation = item.height >= min_w && item.width >= min_h;
            if !meets_minimum_without_rotation && !meets_minimum_with_rotation {
                return Err(format!(
                    "Error -> Item index {} (ID {}): {}x{} is too small (minimum {}x{})",
                    index, item.id, item.width, item.height, min_w, min_h
                ));
            }

            let long_side = item.width.max(item.height) as f64;
            let short_side = item.width.min(item.height) as f64;
            if long_side / short_side > max_aspect_ratio {
                return Err(format!(
                    "Error -> Item index {} (ID {}): {}x{} exceeds max aspect ratio {:.1}:1",
                    index, item.id, item.width, item.height, max_aspect_ratio
                ));
            }

            let area = u128::from(item.width) * u128::from(item.height);
            min_area = min_area.min(area);
            max_area = max_area.max(area);
        }

        if min_area != u128::MAX && max_area > min_area * max_area_spread_ratio {
            return Err(format!(
                "Error -> Size spread too wide: largest rect area ({}) is more than {}x smallest ({})",
                max_area, max_area_spread_ratio, min_area
            ));
        }

        Ok((stock.width, stock.height, stock_area, rects_area))
    }

    pub(super) fn parse_worker_result(
        data: JsValue,
        generation: u64,
    ) -> Result<WorkerPackingResult, String> {
        if !Array::is_array(&data) {
            return Err("Error: Packing worker returned an invalid response".to_string());
        }
        let response = Array::from(&data);
        if response.length() < 3 || response.get(0).as_f64() != Some(generation as f64) {
            return Err("Error: Packing worker returned a mismatched response".to_string());
        }
        if !response.get(1).as_bool().unwrap_or(false) {
            return Err(response
                .get(2)
                .as_string()
                .unwrap_or_else(|| "Error: Packing worker failed without a reason".to_string()));
        }
        if response.length() != 8 {
            return Err("Error: Packing worker returned an incomplete layout".to_string());
        }

        let largest_offcut_area = response
            .get(2)
            .as_string()
            .and_then(|value| value.parse::<u128>().ok())
            .ok_or_else(|| "Error: Packing worker returned an invalid offcut area".to_string())?;
        let contour_cut_count = Self::worker_number(&response, 3, "contour cut count")?;
        let search_steps = Self::worker_number(&response, 4, "search step count")?;
        let search_budget = Self::worker_number(&response, 5, "search budget")?;
        let search_budget_exhausted = response
            .get(6)
            .as_bool()
            .ok_or_else(|| "Error: Packing worker returned an invalid budget status".to_string())?;
        let rectangles = response.get(7);
        if !Array::is_array(&rectangles) {
            return Err("Error: Packing worker returned invalid placed rectangles".to_string());
        }
        let rectangles = Array::from(&rectangles);
        let mut placed_rects = Vec::with_capacity(rectangles.length() as usize);
        for index in 0..rectangles.length() {
            let values = rectangles.get(index);
            if !Array::is_array(&values) {
                return Err("Error: Packing worker returned an invalid rectangle".to_string());
            }
            let values = Array::from(&values);
            if values.length() != 6 {
                return Err("Error: Packing worker returned an incomplete rectangle".to_string());
            }
            placed_rects.push(PlacedRect {
                id: Self::worker_u32(&values, 0, "item ID")?,
                x: Self::worker_i32(&values, 1, "x coordinate")?,
                y: Self::worker_i32(&values, 2, "y coordinate")?,
                width: Self::worker_i32(&values, 3, "rectangle width")?,
                height: Self::worker_i32(&values, 4, "rectangle height")?,
                hex_color: values
                    .get(5)
                    .as_string()
                    .ok_or_else(|| "Error: Packing worker returned an invalid color".to_string())?,
            });
        }

        Ok(WorkerPackingResult {
            largest_offcut_area,
            contour_cut_count,
            search_steps,
            search_budget,
            search_budget_exhausted,
            placed_rects,
        })
    }

    fn worker_number(values: &Array, index: u32, name: &str) -> Result<usize, String> {
        let value = values.get(index).as_f64().ok_or_else(|| {
            format!("Error: Packing worker returned an invalid {name}")
        })?;
        if !value.is_finite() || value < 0.0 || value.fract() != 0.0 || value > usize::MAX as f64 {
            return Err(format!("Error: Packing worker returned an invalid {name}"));
        }
        Ok(value as usize)
    }

    fn worker_u32(values: &Array, index: u32, name: &str) -> Result<u32, String> {
        let value = Self::worker_number(values, index, name)?;
        u32::try_from(value).map_err(|_| format!("Error: Packing worker returned an invalid {name}"))
    }

    fn worker_i32(values: &Array, index: u32, name: &str) -> Result<i32, String> {
        let value = values.get(index).as_f64().ok_or_else(|| {
            format!("Error: Packing worker returned an invalid {name}")
        })?;
        if !value.is_finite()
            || value.fract() != 0.0
            || value < i32::MIN as f64
            || value > i32::MAX as f64
        {
            return Err(format!("Error: Packing worker returned an invalid {name}"));
        }
        Ok(value as i32)
    }
}