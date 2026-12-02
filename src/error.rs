use crate::ui;

pub trait HandleError<T> {
    /// Show the error in the bottom bar without consuming the result.
    fn handle_err(self, name: &str) -> Self;
}

impl<T, E: std::fmt::Display> HandleError<T> for Result<T, E> {
    fn handle_err(self, name: &str) -> Self {
        if let Err(error) = &self {
            ui::show_error(format!("{name}: {error:#}"));
        }
        self
    }
}
