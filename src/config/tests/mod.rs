//! Unit tests for podbot configuration types.
//!
//! This module contains tests organized into:
//! - [`helpers`] - Shared fixtures and helper functions
//! - [`types_tests`] - Basic type and serialization tests
//! - [`validation`] - `GitHubConfig` validation tests
//! - [`layer_precedence_tests`] - `MergeComposer` layer precedence tests
//! - [`hosting_layer_precedence_tests`] - Hosting layer precedence tests
//! - [`hosting_types_tests`] - Hosting schema defaults and serialization tests
//! - [`semantic_validation_tests`] - Hosted-era semantic validation tests
//! - [`env_vars_tests`] - Environment-variable mapping and parsing tests
//! - [`loader_discovery_env_tests`] - Injected discovery snapshot tests
//! - [`overrides_tests`] - Sparse JSON conversion tests for host overrides

mod env_vars_tests;
mod helpers;
mod hosting_layer_precedence_tests;
mod hosting_types_tests;
mod layer_precedence_tests;
mod loader_discovery_env_tests;
mod overrides_tests;
mod semantic_validation_tests;
mod types_tests;
mod validation;
