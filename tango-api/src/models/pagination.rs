use serde::{Deserialize, Serialize};

use crate::errors::ApiError;

#[derive(Deserialize, Serialize, Debug, Clone, Copy)]
pub struct PaginationParams {
    pub page: u32,
    pub page_size: u32,
}

impl PaginationParams {
    pub fn validate(&self) -> Result<(), ApiError> {
        if self.page == 0 {
            return Err(ApiError::BadRequest(
                "page must be greater than 0".to_string(),
            ));
        }
        if self.page_size == 0 {
            return Err(ApiError::BadRequest(
                "page_size must be greater than 0".to_string(),
            ));
        }
        if self.page_size > 100 {
            return Err(ApiError::BadRequest(
                "page_size cannot exceed 100".to_string(),
            ));
        }
        Ok(())
    }

    pub fn page(&self) -> u32 {
        self.page
    }

    pub fn page_size(&self) -> u32 {
        self.page_size
    }

    pub fn offset(&self) -> u32 {
        (self.page - 1) * self.page_size
    }
}

#[derive(Serialize)]
pub struct PaginatedResponse<T> {
    pub total: u64,
    pub total_pages: u32,
    pub current_page: u32,
    pub page_size: u32,
    pub results: Vec<T>,
}

impl<T> PaginatedResponse<T> {
    pub fn new(results: Vec<T>, total: u64, pagination: &PaginationParams) -> Self {
        let page_size = pagination.page_size();
        Self {
            total,
            // A f64 quotient rather than integer arithmetic: this is a page
            // count, not a record, and rounding it is exactly right.
            total_pages: (total as f64 / page_size as f64).ceil() as u32,
            current_page: pagination.page(),
            page_size,
            results,
        }
    }
}
