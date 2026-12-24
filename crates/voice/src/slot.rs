use std::time::{Duration, Instant};

use anyhow::{Error, Result};

/// Wait between attempts to open a device, so a missing one does not stall the audio thread.
const RETRY_INTERVAL: Duration = Duration::from_secs(2);

/// What [`DeviceSlot::poll`] did.
#[derive(Debug)]
pub(crate) enum SlotChange {
    Unchanged,
    Opened,
    /// The device could not be opened. Reported once per outage; retries stay quiet.
    Failed(Error),
}

/// Keeps a chosen audio device open, reopening it whenever its stream is lost.
///
/// Windows ends a stream when the default device changes, so the stream has to be
/// built again to carry on with the new default.
pub(crate) struct DeviceSlot<T> {
    /// `None` follows the system default.
    device: Option<String>,
    stream: Option<T>,
    /// Earliest next attempt; `None` opens on the next poll.
    retry_at: Option<Instant>,
    failure_reported: bool,
}

impl<T> DeviceSlot<T> {
    pub fn new(device: Option<String>) -> Self {
        Self {
            device,
            stream: None,
            retry_at: None,
            failure_reported: false,
        }
    }

    /// Switches to another device, opened on the next poll.
    pub fn select(&mut self, device: Option<String>) {
        *self = Self::new(device);
    }

    pub fn stream_mut(&mut self) -> Option<&mut T> {
        self.stream.as_mut()
    }

    /// Drops a lost stream, and opens the device if it is not open.
    pub fn poll(
        &mut self,
        now: Instant,
        is_lost: impl FnOnce(&T) -> bool,
        open: impl FnOnce(Option<&str>) -> Result<T>,
    ) -> SlotChange {
        if self.stream.as_ref().is_some_and(is_lost) {
            self.stream = None;
        }
        if self.stream.is_some() || self.retry_at.is_some_and(|at| now < at) {
            return SlotChange::Unchanged;
        }
        // Set on success too: a device that opens and dies at once is not hammered.
        self.retry_at = Some(now + RETRY_INTERVAL);
        match open(self.device.as_deref()) {
            Ok(stream) => {
                self.stream = Some(stream);
                self.failure_reported = false;
                SlotChange::Opened
            }
            Err(_) if self.failure_reported => SlotChange::Unchanged,
            Err(err) => {
                self.failure_reported = true;
                SlotChange::Failed(err)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::anyhow;

    fn never(_: Option<&str>) -> Result<u32> {
        panic!("must not open")
    }

    #[test]
    fn a_lost_stream_is_reopened_on_the_same_device() {
        let start = Instant::now();
        let mut slot = DeviceSlot::new(Some("mic".to_owned()));
        assert!(matches!(slot.poll(start, |_| false, |_| Ok(1)), SlotChange::Opened));
        assert!(matches!(slot.poll(start, |_| false, never), SlotChange::Unchanged));

        let later = start + RETRY_INTERVAL;
        let change = slot.poll(later, |_| true, |device| {
            assert_eq!(device, Some("mic"));
            Ok(2)
        });
        assert!(matches!(change, SlotChange::Opened));
        assert_eq!(slot.stream_mut(), Some(&mut 2));
    }

    #[test]
    fn a_missing_device_is_retried_and_reported_once() {
        let start = Instant::now();
        let mut slot = DeviceSlot::<u32>::new(None);
        let fail = |_: Option<&str>| Err(anyhow!("no device"));
        assert!(matches!(slot.poll(start, |_| false, fail), SlotChange::Failed(_)));
        // Not before the interval has passed.
        assert!(matches!(slot.poll(start, |_| false, never), SlotChange::Unchanged));

        let second = start + RETRY_INTERVAL;
        assert!(matches!(slot.poll(second, |_| false, fail), SlotChange::Unchanged));
        let third = second + RETRY_INTERVAL;
        assert!(matches!(slot.poll(third, |_| false, |_| Ok(7)), SlotChange::Opened));

        // A new outage is reported again.
        let fourth = third + RETRY_INTERVAL;
        assert!(matches!(slot.poll(fourth, |_| true, fail), SlotChange::Failed(_)));
        assert_eq!(slot.stream_mut(), None);
    }

    #[test]
    fn choosing_another_device_opens_it_without_waiting() {
        let now = Instant::now();
        let mut slot = DeviceSlot::new(None);
        slot.poll(now, |_| false, |_| Ok(1));
        slot.select(Some("other".to_owned()));
        let change = slot.poll(now, |_| false, |device| {
            assert_eq!(device, Some("other"));
            Ok(2)
        });
        assert!(matches!(change, SlotChange::Opened));
    }
}
