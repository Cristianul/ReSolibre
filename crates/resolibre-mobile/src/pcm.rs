//! Media3 signed PCM adapter. Histories belong to one render thread, never the UI.
use resolibre_core::equalizer::{BAND_Q, Equalizer, FREQUENCIES};

#[derive(Default, Clone, Copy)]
struct Section {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    delay: [[f64; 2]; 8],
}
impl Section {
    /// Normalize one peaking section, bypassing centers above the negotiated Nyquist limit.
    fn tune(&mut self, rate: f64, hz: f64, db: f64) {
        if hz * 2.0 >= rate || db == 0.0 {
            *self = Self {
                b0: 1.0,
                ..Self::default()
            };
            return;
        }
        let omega = std::f64::consts::TAU * hz / rate;
        let alpha = omega.sin() / (2.0 * BAND_Q);
        let gain = 10f64.powf(db / 40.0);
        let a0 = 1.0 + alpha / gain;
        self.b0 = (1.0 + alpha * gain) / a0;
        self.b1 = -2.0 * omega.cos() / a0;
        self.b2 = (1.0 - alpha * gain) / a0;
        self.a1 = self.b1;
        self.a2 = (1.0 - alpha / gain) / a0;
    }
    /// Transposed direct form II with independent channel history.
    fn sample(&mut self, x: f64, channel: usize) -> f64 {
        let d = &mut self.delay[channel];
        let y = self.b0 * x + d[0];
        d[0] = self.b1 * x - self.a1 * y + d[1];
        d[1] = self.b2 * x - self.a2 * y;
        y
    }
}
#[derive(Default)]
pub(super) struct Filter {
    sections: [Section; 10],
    settings: Equalizer,
    rate: u32,
    gain: f64,
}
impl Filter {
    /// Process complete interleaved frames. Invalid formats and bypass preserve original samples.
    pub fn render(
        &mut self,
        pcm: &mut [i16],
        rate: u32,
        channels: usize,
        eq: Equalizer,
        flush: bool,
    ) {
        if flush || rate != self.rate || !eq.enabled() {
            *self = Self::default();
        }
        if !eq.enabled()
            || !(1..=8).contains(&channels)
            || rate == 0
            || !pcm.len().is_multiple_of(channels)
        {
            return;
        }
        if self.settings != eq {
            self.rate = rate;
            self.settings = eq;
            self.gain = 10f64.powf(eq.preamp() / 20.0);
            for (i, hz) in FREQUENCIES.iter().enumerate() {
                self.sections[i].tune(rate as f64, *hz, eq.bands()[i]);
            }
        }
        for frame in pcm.chunks_exact_mut(channels) {
            for (channel, sample) in frame.iter_mut().enumerate() {
                let mut value = *sample as f64 * self.gain;
                for section in &mut self.sections {
                    value = section.sample(value, channel);
                }
                *sample = value.round() as i16;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Verify measured center gain, isolation, low-rate bypass, boot and disabled behavior.
    #[test]
    fn gains_are_audible_and_channels_stay_independent() {
        let mut filter = Filter::default();
        for (index, hz) in FREQUENCIES.iter().enumerate() {
            let mut pcm: Vec<i16> = (0..48000)
                .flat_map(|i| {
                    [
                        ((i as f64 * std::f64::consts::TAU * hz / 48000.0).sin() * 5000.0) as i16,
                        0,
                    ]
                })
                .collect();
            let original = pcm.clone();
            filter.render(&mut pcm, 48000, 2, Equalizer::default(), true);
            assert_eq!(original, pcm);
            let mut gains = [0.0; 10];
            gains[index] = 6.0;
            let eq = Equalizer::new(true, gains, 0.0).unwrap();
            filter.render(&mut pcm, 48000, 2, eq, true);
            assert!(pcm.iter().skip(1).step_by(2).all(|s| *s == 0));
            // At 16 kHz a 48 kHz sample grid never reaches the sine peak. Compare power.
            let energy = |block: &[i16]| {
                block[48000..]
                    .iter()
                    .map(|s| f64::from(*s).powi(2))
                    .sum::<f64>()
            };
            let measured = 10.0 * (energy(&pcm) / energy(&original)).log10();
            assert!((measured - 6.0).abs() < 0.03, "{hz} Hz: {measured} dB");
            if *hz >= 4000.0 {
                filter.render(&mut pcm, 8000, 2, eq, true);
                let mut copy = original.clone();
                filter.render(&mut copy, 8000, 2, eq, true);
                assert_eq!(copy, original);
            }
        }
    }
}
