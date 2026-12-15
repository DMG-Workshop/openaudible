//! AudioShelf core: library database, folder scanning, media probing and
//! FFmpeg conversion jobs, plus Audible account sign-in and catalog sync. Contains no UI code so it can be tested headless.

pub mod audible;
pub mod db;
pub mod error;
pub mod jobs;
pub mod library;
pub mod matching;
pub mod media;
pub mod scan;

pub use error::AppError;
pub use jobs::{ConvertOpts, EventSink, JobEvent, JobManager, JobStatus};
pub use media::probe::Chapter;
