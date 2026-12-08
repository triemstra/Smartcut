use js_sys::Array;
use wasm_bindgen::{prelude::*, JsCast, JsValue};
use web_sys::{DedicatedWorkerGlobalScope, MessageEvent};
use Smartcut::{pack_rectangles, Item};

fn main() {
    console_error_panic_hook::set_once();
    let scope = DedicatedWorkerGlobalScope::from(JsValue::from(js_sys::global()));
    let scope_for_messages = scope.clone();

    let onmessage = Closure::wrap(Box::new(move |event: MessageEvent| {
        let response = match parse_request(event.data()) {
            Ok((generation, stock_width, stock_height, items)) => {
                match pack_rectangles(stock_width, stock_height, &items) {
                    Ok(result) => successful_response(generation, result),
                    Err(error) => failed_response(generation, error),
                }
            }
            Err((generation, error)) => failed_response(generation, error),
        };

        if let Err(error) = scope_for_messages.post_message(&response) {
            web_sys::console::error_1(&format!("Unable to post packing result: {error:?}").into());
        }
    }) as Box<dyn FnMut(MessageEvent)>);
    scope.set_onmessage(Some(onmessage.as_ref().unchecked_ref()));
    onmessage.forget();

    if let Err(error) = scope.post_message(&Array::new().into()) {
        web_sys::console::error_1(
            &format!("Unable to announce worker readiness: {error:?}").into(),
        );
    }
}

fn parse_request(data: JsValue) -> Result<(JsValue, u32, u32, Vec<Item>), (JsValue, String)> {
    if !Array::is_array(&data) {
        return Err((
            JsValue::NULL,
            "Error: Packing worker received an invalid request".to_string(),
        ));
    }
    let request = Array::from(&data);
    let generation = request.get(0);
    if request.length() != 4 {
        return Err((
            generation,
            "Error: Packing worker received an incomplete request".to_string(),
        ));
    }
    let stock_width =
        read_u32(&request, 1, "stock width").map_err(|error| (generation.clone(), error))?;
    let stock_height =
        read_u32(&request, 2, "stock height").map_err(|error| (generation.clone(), error))?;
    let items_value = request.get(3);
    if !Array::is_array(&items_value) {
        return Err((
            generation,
            "Error: Packing worker received invalid item data".to_string(),
        ));
    }
    let item_values = Array::from(&items_value);
    let mut items = Vec::with_capacity(item_values.length() as usize);
    for index in 0..item_values.length() {
        let values = item_values.get(index);
        if !Array::is_array(&values) {
            return Err((
                generation,
                "Error: Packing worker received an invalid item".to_string(),
            ));
        }
        let values = Array::from(&values);
        if values.length() != 4 {
            return Err((
                generation,
                "Error: Packing worker received an incomplete item".to_string(),
            ));
        }
        items.push(Item {
            id: read_u32(&values, 0, "item ID").map_err(|error| (generation.clone(), error))?,
            width: read_u32(&values, 1, "item width")
                .map_err(|error| (generation.clone(), error))?,
            height: read_u32(&values, 2, "item height")
                .map_err(|error| (generation.clone(), error))?,
            color: read_u32(&values, 3, "item color")
                .map_err(|error| (generation.clone(), error))?,
        });
    }

    Ok((generation, stock_width, stock_height, items))
}

fn read_u32(values: &Array, index: u32, field: &str) -> Result<u32, String> {
    let value = values
        .get(index)
        .as_f64()
        .ok_or_else(|| format!("Error: Packing worker received an invalid {field}"))?;
    if !value.is_finite() || value < 0.0 || value.fract() != 0.0 || value > u32::MAX as f64 {
        return Err(format!("Error: Packing worker received an invalid {field}"));
    }
    Ok(value as u32)
}

fn successful_response(generation: JsValue, result: Smartcut::PackingResult) -> JsValue {
    let response = Array::new();
    response.push(&generation);
    response.push(&JsValue::TRUE);
    response.push(&JsValue::from_str(&result.largest_offcut_area.to_string()));
    response.push(&JsValue::from_f64(result.contour_cut_count as f64));
    response.push(&JsValue::from_f64(result.search_steps as f64));
    response.push(&JsValue::from_f64(result.search_budget as f64));
    response.push(&JsValue::from_bool(result.search_budget_exhausted));

    let rectangles = Array::new();
    for rect in result.placed_rects {
        let values = Array::new();
        values.push(&JsValue::from_f64(rect.id as f64));
        values.push(&JsValue::from_f64(rect.x as f64));
        values.push(&JsValue::from_f64(rect.y as f64));
        values.push(&JsValue::from_f64(rect.width as f64));
        values.push(&JsValue::from_f64(rect.height as f64));
        values.push(&JsValue::from_str(&rect.hex_color));
        rectangles.push(&values);
    }
    response.push(&rectangles);
    response.into()
}

fn failed_response(generation: JsValue, error: String) -> JsValue {
    let response = Array::new();
    response.push(&generation);
    response.push(&JsValue::FALSE);
    response.push(&JsValue::from_str(&error));
    response.into()
}
