//! Native adapters for mobile playback. Portable decisions are owned by resolibre-core.
#[cfg(any(test, target_os = "android"))]
mod analysis;
#[cfg(target_os = "android")]
mod android;
#[cfg(any(test, target_os = "android", target_os = "ios"))]
mod devices;
#[cfg(any(test, target_os = "ios"))]
mod ios;
#[cfg(any(test, target_os = "android"))]
mod pcm;
#[cfg(any(test, target_os = "android"))]
mod stream;
