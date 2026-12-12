//! AWS Lambda invocation boundary for the request-scoped backend.

use std::time::Duration;

use async_trait::async_trait;
use aws_sdk_lambda::primitives::Blob;
use thiserror::Error;
use tokio::time::timeout;

#[derive(Debug, Clone)]
pub struct LambdaInvokeRequest {
    pub function_arn: String,
    pub qualifier: String,
    pub payload: Vec<u8>,
    pub invocation_timeout: Duration,
}

#[derive(Debug, Clone)]
pub struct LambdaInvokeResponse {
    pub payload: Vec<u8>,
    pub function_error: Option<String>,
}

#[derive(Debug, Error)]
pub enum LambdaInvokeError {
    #[error("Lambda invocation timed out")]
    Timeout,
    #[error("Lambda invocation failed: {0}")]
    Service(String),

    #[error("Lambda returned a function error: {0}")]
    Function(String),
    #[error("Lambda returned an empty response")]
    EmptyResponse,
}

#[async_trait]
pub trait LambdaInvoker: Send + Sync {
    async fn invoke(
        &self,
        request: LambdaInvokeRequest,
    ) -> Result<LambdaInvokeResponse, LambdaInvokeError>;
}

pub struct AwsSdkLambdaInvoker {
    client: aws_sdk_lambda::Client,
}

impl AwsSdkLambdaInvoker {
    pub async fn new(region: &str) -> Self {
        let config = aws_config::defaults(aws_config::BehaviorVersion::latest())
            .region(aws_config::Region::new(region.to_owned()))
            .load()
            .await;

        Self {
            client: aws_sdk_lambda::Client::new(&config),
        }
    }
}

#[async_trait]
impl LambdaInvoker for AwsSdkLambdaInvoker {
    async fn invoke(
        &self,
        request: LambdaInvokeRequest,
    ) -> Result<LambdaInvokeResponse, LambdaInvokeError> {
        let invoke = async {
            self.client
                .invoke()
                .function_name(&request.function_arn)
                .qualifier(&request.qualifier)
                .payload(Blob::new(request.payload))
                .send()
                .await
                .map_err(|error| LambdaInvokeError::Service(error.to_string()))
        };

        let response = timeout(request.invocation_timeout, invoke)
            .await
            .map_err(|_| LambdaInvokeError::Timeout)??;

        if let Some(function_error) = response.function_error() {
            return Err(LambdaInvokeError::Function(function_error.to_owned()));
        }

        let payload = response
            .payload()
            .map(|blob| blob.as_ref().to_vec())
            .filter(|payload| !payload.is_empty())
            .ok_or(LambdaInvokeError::EmptyResponse)?;

        Ok(LambdaInvokeResponse {
            payload,
            function_error: None,
        })
    }
}
