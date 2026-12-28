use stripe::{ParseIdError, StripeError};
use thiserror::Error;

#[derive(Error, Debug)]
pub enum PaymentError {
    #[error("Payment Error: {0}")]
    Generic(String),
    #[error("Stripe Error: {0}")]
    Paypal(#[from] StripeError),
    #[error("Stripe Id Error: {0}")]
    IdError(#[from] ParseIdError),
}

impl PaymentError {
    /// Loggable description without Stripe's message, which can quote the request.
    pub fn kind(&self) -> String {
        match self {
            Self::Generic(_) => "generic".into(),
            Self::Paypal(StripeError::Stripe(e)) => {
                format!("stripe {} {}", e.http_status, e.error_type)
            }
            Self::Paypal(StripeError::Timeout) => "stripe timeout".into(),
            Self::Paypal(_) => "stripe client".into(),
            Self::IdError(_) => "invalid id".into(),
        }
    }
}

pub type PaymentResult<T> = std::result::Result<T, PaymentError>;
