//! Shared plumbing for the M0 spikes: a Win32 window, a D3D11 device,
//! a flip-model swap chain with a frame-latency waitable object, and
//! GPU timestamp queries.

pub mod gfx;
pub mod stats;
