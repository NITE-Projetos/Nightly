use nightly_domain::DomainError;
use nightly_policy::PolicyError;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum InfraError {
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error("migration error: {0}")]
    Migration(#[from] sqlx::migrate::MigrateError),
    #[error("http error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("policy error: {0}")]
    Policy(#[from] PolicyError),
    #[error("domain error: {0}")]
    Domain(#[from] DomainError),
    #[error("configuration error: {0}")]
    Config(String),
}

impl From<InfraError> for DomainError {
    fn from(value: InfraError) -> Self {
        match value {
            InfraError::Domain(err) => err,
            InfraError::Policy(PolicyError::Forbidden { role, permission }) => {
                DomainError::Forbidden(format!("role '{role}' lacks permission '{permission}'"))
            }
            InfraError::Policy(PolicyError::QuotaExceeded {
                dimension,
                requested,
                available,
                limit,
            }) => DomainError::QuotaExceeded {
                dimension: dimension.to_string(),
                requested,
                available,
                limit,
            },
            InfraError::Database(sqlx::Error::RowNotFound) => {
                DomainError::NotFound("record not found".to_string())
            }
            InfraError::Database(sqlx::Error::Database(db_err))
                if db_err.code().as_deref() == Some("23505") =>
            {
                DomainError::Conflict("resource already exists".to_string())
            }
            other => DomainError::Internal(other.to_string()),
        }
    }
}
