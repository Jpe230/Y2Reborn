//! Stereo filtering for external PCM, which bypasses the local decoder.
use reborn_core::EqBand;

#[derive(Default)]
pub(super) struct Equalizer {
    config: Option<(f32, Vec<EqBand>)>,
    rate: u32,
    preamp: f32,
    stages: Vec<Stage>,
}
struct Stage {
    coeff: [f32; 5],
    delay: [[f32; 2]; 2],
}
impl Equalizer {
    pub fn configure(&mut self, config: Option<(f32, Vec<EqBand>)>) {
        self.config = config;
        self.reset();
    }
    pub fn reset(&mut self) {
        self.rate = 0;
    }
    pub fn process(&mut self, bytes: &mut [u8], rate: u32) {
        let Some((db, bands)) = &self.config else {
            return;
        };
        if self.rate != rate {
            self.rate = rate;
            self.preamp = 10f32.powf(db / 20.);
            self.stages.clear();
            for band in bands {
                if band.gain_db == 0. || band.q <= 0. || band.frequency_hz >= rate as f32 / 2. {
                    continue;
                }
                let [a, b, c, d, e, f] = reborn_core::eq::coefficients(band, rate.into());
                let coeff = [a, b, c, e, f].map(|x| (x / d) as f32);
                self.stages.push(Stage {
                    coeff,
                    delay: [[0.; 2]; 2],
                });
            }
        }
        for (i, bytes) in bytes.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            let mut x = i16::from_le_bytes([bytes[0], bytes[1]]) as f32 * self.preamp;
            for stage in &mut self.stages {
                let [b0, b1, b2, a1, a2] = stage.coeff;
                let z = &mut stage.delay[i % 2];
                let y = x * b0 + z[0];
                z[0] = x * b1 - y * a1 + z[1];
                z[1] = x * b2 - y * a2;
                x = y;
            }
            bytes.copy_from_slice(&(x.round() as i16).to_le_bytes());
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn flat_bypass_and_independent_channels() {
        let mut eq = Equalizer::default();
        let mut pcm = [0u8; 64];
        pcm[1] = 64;
        let original = pcm;
        eq.process(&mut pcm, 44100);
        assert_eq!(pcm, original);
        eq.configure(Some((
            -6.,
            vec![EqBand {
                gain_db: 3.,
                ..Default::default()
            }],
        )));
        eq.process(&mut pcm, 44100);
        assert_ne!(pcm, original);
        assert!(pcm.as_chunks::<4>().0.iter().all(|f| f[2..] == [0, 0]));
        eq.reset();
        let mut silent = [0; 64];
        eq.process(&mut silent, 44100);
        assert_eq!(silent, [0; 64]);
    }
}
