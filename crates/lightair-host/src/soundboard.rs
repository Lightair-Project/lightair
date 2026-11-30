//! The soundboard (docs/13, "Built-in replacements"): one source of kind [`KIND`] with a mixer
//! track of its own plays the pads' sounds, one at a time, into the mix (so the stream and
//! recordings hear them, and its fader and effects apply). It's in no scene: an output channel
//! of its own keeps it running. A pad sets its file and starts it again.

pub const KIND: &str = "lightair_soundboard";
