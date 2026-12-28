//! Opus policy and decoder for one audio sink. Only a channel map, sample
//! timing and compressed packets cross the pipe. Device selection, queue
//! ownership and local feedback stay in the output broker.
use std::{
    cell::RefCell,
    ffi::{c_int, c_void},
    ptr::{self, NonNull},
};

// The SDK worker links the bundled codec statically. The explicit native
// mode links these same entry points against the client's system libopus.
unsafe extern "C" {
    fn opus_multistream_decoder_create(
        rate: c_int,
        channels: c_int,
        streams: c_int,
        coupled: c_int,
        map: *const u8,
        err: *mut c_int,
    ) -> *mut c_void;
    fn opus_multistream_decode(
        decoder: *mut c_void,
        packet: *const u8,
        bytes: c_int,
        pcm: *mut i16,
        frames: c_int,
        fec: c_int,
    ) -> c_int;
    fn opus_multistream_decoder_destroy(decoder: *mut c_void);
}

struct Decoder {
    handle: NonNull<c_void>,
    channels: usize,
    conceal: usize,
    pcm: Vec<i16>,
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: This sink owns the decoder until replacement or shutdown.
        unsafe { opus_multistream_decoder_destroy(self.handle.as_ptr()) }
    }
}

impl Decoder {
    fn open(data: &[u8]) -> Option<Self> {
        // 32-bit sample rate, 16-bit PLC duration, 16-bit packet limit,
        // stream counts, then one index per channel. All counts are bounded.
        let (header, map) = data.split_first_chunk::<10>()?;
        let rate = u32::from_le_bytes(header[..4].try_into().ok()?);
        let conceal = u16::from_le_bytes(header[4..6].try_into().ok()?);
        let limit = u16::from_le_bytes(header[6..8].try_into().ok()?);
        let streams = header[8];
        let coupled = header[9];
        let coded = streams.checked_add(coupled)?;
        if !matches!(rate, 8000 | 12000 | 16000 | 24000 | 48000)
            || !(1..=255).contains(&map.len())
            || streams == 0
            || coupled > streams
            || map.iter().any(|&index| index != 255 && index >= coded)
            || !(1..=limit).contains(&conceal)
            || !u32::from(conceal).is_multiple_of(rate / 400)
            || u32::from(limit) > rate * 120 / 1000
        {
            return None;
        }
        let mut error = 0;
        // SAFETY: The channel mapping has exactly map.len() validated indices.
        // The library copies it during creation and retains no slice pointers.
        let handle = NonNull::new(unsafe {
            opus_multistream_decoder_create(
                rate as c_int,
                map.len() as c_int,
                streams.into(),
                coupled.into(),
                map.as_ptr(),
                &mut error,
            )
        })?;
        Some(Self {
            handle,
            channels: map.len(),
            conceal: usize::from(conceal),
            pcm: vec![0; usize::from(limit) * map.len()],
        })
    }

    fn decode(&mut self, packet: &[u8], reply: &mut Vec<u8>) -> Option<()> {
        if packet.len() > 1024 * 1024 {
            return None;
        }
        let (data, frames) = if packet.is_empty() {
            (ptr::null(), self.conceal)
        } else {
            (packet.as_ptr(), self.pcm.len() / self.channels)
        };
        // SAFETY: The packet and PCM storage live for the entire call. Both
        // packet and loss paths provide at most pcm.len() / channels frames.
        let got = unsafe {
            opus_multistream_decode(
                self.handle.as_ptr(),
                data,
                packet.len() as c_int,
                self.pcm.as_mut_ptr(),
                frames as c_int,
                0,
            )
        };
        let count = (got.max(0) as usize).checked_mul(self.channels)?;
        let pcm = self.pcm.get(..count)?;
        reply.reserve(4 + count * 2);
        reply.extend_from_slice(&got.to_le_bytes());
        reply.extend(pcm.iter().flat_map(|sample| sample.to_le_bytes()));
        Some(())
    }
}

thread_local! {
    // A sink owns one ordered request stream for its whole lifetime. A new
    // format replaces the previous decoder, including its concealment state.
    static CURRENT: RefCell<Sink> = const { RefCell::new(Sink(None)) };
}

pub fn request(input: &[u8]) -> Option<Vec<u8>> {
    let mut reply = Vec::new();
    CURRENT.with_borrow_mut(|sink| sink.append_reply(input, &mut reply))?;
    Some(reply)
}

// Each multiplexed audio instance has independent codec and loss history.
#[derive(Default)]
pub struct Sink(Option<Decoder>);

impl Sink {
    pub fn append_reply(&mut self, input: &[u8], reply: &mut Vec<u8>) -> Option<()> {
        let decoder = &mut self.0;
        match input {
            [b'F', format @ ..] => {
                *decoder = Decoder::open(format);
                reply.push(u8::from(decoder.is_some()));
                Some(())
            }
            [b'P', packet @ ..] => decoder.as_mut()?.decode(packet, reply),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loss_requires_a_valid_live_configuration() {
        // 48 kHz stereo, 240 frames (5 ms), one coupled stream.
        let mut format = [b'F', 0x80, 0xbb, 0, 0, 240, 0, 240, 0, 1, 1, 0, 1];
        assert_eq!(request(&format), Some(vec![1]));
        let plc = request(b"P").unwrap();
        assert_eq!(&plc[..4], &240_i32.to_le_bytes());
        assert_eq!(plc.len(), 4 + 240 * 2 * 2);
        format[12] = 2;
        assert_eq!(request(&format), Some(vec![0]));
        assert!(request(b"P").is_none());
    }
}
