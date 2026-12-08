fn main() {
    if let Err(error) = Smartcut::start() {
        web_sys::console::error_1(
            &format!("Smartcut initialization failed: {error:?}").into(),
        );
    }
}
