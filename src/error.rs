use crate::ui;

pub trait HandleError<T> {
    /// Log the error and show it in the bottom bar without consuming the result.
    fn handle_err(self, name: &str) -> Self;
}

impl<T> HandleError<T> for anyhow::Result<T> {
    fn handle_err(self, name: &str) -> Self {
        if let Err(error) = &self {
            log::warn!("{name}: {error:#}");
            ui::show_error(format!("{name}: {error}"));
        }
        self
    }
}
