mod hardware;
mod mixer;
mod pixels;
mod reader;
mod stream;

use std::ops::ControlFlow;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::Duration;

use pageframe_dom::node::PixelFormat;
use url::Url;
use windows::Win32::Media::MediaFoundation::{
    IMFSample, IMFSourceReader, MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND,
    MF_MT_SUBTYPE, MF_SOURCE_READER_FIRST_AUDIO_STREAM, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
    MF_VERSION, MFAudioFormat_Float, MFMediaType_Audio, MFMediaType_Video, MFSTARTUP_LITE,
    MFShutdown, MFStartup, MFVideoFormat_NV12, MFVideoFormat_RGB32,
};
use windows::Win32::Media::{TIMERR_NOERROR, timeBeginPeriod, timeEndPeriod};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};

use self::mixer::Track;
use self::pixels::{FrameBuffers, VideoFormat, audio_frames};
use self::reader::{
    Reader, Streams, duration, has_stream, open_reader, select, select_streams, set_position,
    stream_index,
};
use super::shared::{
    Command, ElementKind, Failure, Frame, MEDIA_ERR_ABORTED, MEDIA_ERR_DECODE,
    MEDIA_ERR_SRC_NOT_SUPPORTED, Metadata, Shared,
};
use super::source;
use crate::http::HttpClient;

pub(crate) const SUPPORTED: bool = true;
const SEEK_ROUNDING: f64 = 0.000_000_1;
const SEEK_BIAS: f64 = 0.001;
const AUDIO_PREROLL: f64 = 0.08;
const AUDIO_AHEAD: f64 = 0.5;
const AUDIO_BEHIND: f64 = 0.2;
const IDLE_STEP: Duration = Duration::from_millis(20);
const MAX_STEP: Duration = Duration::from_millis(50);
const MIN_STEP: Duration = Duration::from_millis(1);

pub(crate) fn spawn(
    url: Url,
    kind: ElementKind,
    http: HttpClient,
    commands: Receiver<Command>,
    shared: Arc<Shared>,
) -> std::io::Result<JoinHandle<()>> {
    std::thread::Builder::new()
        .name("pageframe-media".to_string())
        .spawn(move || run(&url, kind, &http, &commands, &shared))
}

fn run(
    url: &Url,
    kind: ElementKind,
    http: &HttpClient,
    commands: &Receiver<Command>,
    shared: &Arc<Shared>,
) {
    // SAFETY: this thread initialises COM once and balances it with CoUninitialize.
    if let Err(error) = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok() {
        shared.fail(Failure::new(
            MEDIA_ERR_SRC_NOT_SUPPORTED,
            format!("initialize media COM: {error}"),
        ));
        return;
    }
    // SAFETY: COM is initialised on this thread and MFShutdown below balances it.
    if let Err(error) = unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) } {
        shared.fail(Failure::new(
            MEDIA_ERR_SRC_NOT_SUPPORTED,
            format!("start Media Foundation: {error}"),
        ));
    } else {
        match Session::open(url, kind, http, shared) {
            Ok(mut session) => {
                if session.prime(0.0, None, Prime::Initial).is_continue() {
                    let _ = session.run(commands);
                }
            }
            Err(failure) if !shared.is_stopped() => {
                shared.fail(shared.take_network().unwrap_or(failure));
            }
            Err(_) => {}
        }
        // SAFETY: balances MFStartup above; the session and its readers are dropped.
        if let Err(error) = unsafe { MFShutdown() } {
            tracing::warn!(%error, "Media Foundation shutdown failed");
        }
    }
    // SAFETY: balances the successful CoInitializeEx above on the same thread.
    unsafe { CoUninitialize() };
}

fn proceed(shared: &Shared) -> Result<(), Failure> {
    if shared.is_stopped() {
        Err(Failure::new(MEDIA_ERR_ABORTED, "media loading stopped"))
    } else {
        Ok(())
    }
}

fn unsupported(error: &windows_core::Error) -> Failure {
    Failure::new(
        MEDIA_ERR_SRC_NOT_SUPPORTED,
        format!("open media: {}", error.message()),
    )
}

fn decode_error(error: &windows_core::Error) -> Failure {
    Failure::new(
        MEDIA_ERR_DECODE,
        format!("decode media: {}", error.message()),
    )
}

struct VideoSample {
    sample: IMFSample,
    time: f64,
    format: VideoFormat,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VideoOutput {
    Nv12,
    Rgb32,
}

impl VideoSample {
    fn into_frame(self, buffers: &mut FrameBuffers) -> windows_core::Result<Frame> {
        let pixels = buffers.convert(&self.sample, &self.format)?;
        Ok(Frame {
            width: self.format.crop.2,
            height: self.format.crop.3,
            pixels,
            format: self.format.pixel_format,
            opaque: true,
            media_time: self.time,
        })
    }
}

struct Video {
    format: VideoFormat,
    edit_offset: Option<f64>,
    time_offset: f64,
    pending: Option<VideoSample>,
    last: f64,
    eos: bool,
}

impl Video {
    fn select_rgb32(reader: &IMFSourceReader) -> Result<VideoFormat, Failure> {
        select(
            reader,
            MF_SOURCE_READER_FIRST_VIDEO_STREAM.0,
            &MFMediaType_Video,
            &MFVideoFormat_RGB32,
        )
        .map_err(|error| {
            Failure::new(
                MEDIA_ERR_DECODE,
                format!("configure RGB32 video output: {error}"),
            )
        })?;
        VideoFormat::read(reader).map_err(|error| decode_error(&error))
    }

    fn open(
        reader: &IMFSourceReader,
        edit_offset: Option<f64>,
        output: VideoOutput,
    ) -> Result<Self, Failure> {
        let format = if output == VideoOutput::Nv12
            && select(
                reader,
                MF_SOURCE_READER_FIRST_VIDEO_STREAM.0,
                &MFMediaType_Video,
                &MFVideoFormat_NV12,
            )
            .is_ok()
        {
            match VideoFormat::read(reader) {
                Ok(format) if format.supports_nv12() => format,
                _ => Self::select_rgb32(reader)?,
            }
        } else {
            Self::select_rgb32(reader)?
        };
        Ok(Self {
            format,
            edit_offset,
            time_offset: 0.0,
            pending: None,
            last: 0.0,
            eos: false,
        })
    }

    fn next(
        &mut self,
        reader: &mut Reader,
        shared: &Shared,
        serial: Option<u64>,
    ) -> windows_core::Result<()> {
        self.pending = None;
        while !self.eos && shared.timeline().seek_serial == serial {
            let sample = reader.read_sample(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0, shared)?;
            self.eos = sample.end;
            if sample.changed {
                let format = VideoFormat::read(reader.get()?)?;
                if matches!(format.pixel_format, PixelFormat::Nv12(_)) && !format.supports_nv12() {
                    return Err(windows::Win32::Foundation::E_UNEXPECTED.into());
                }
                self.format = format;
            }
            if let Some((sample, time)) = sample.data {
                if let Some(offset) = self.edit_offset.take()
                    && (time - offset).abs() <= SEEK_ROUNDING
                {
                    self.time_offset = offset;
                }
                let time = (time - self.time_offset).max(0.0);
                self.last = self.last.max(time);
                self.pending = Some(VideoSample {
                    sample,
                    time,
                    format: self.format,
                });
                break;
            }
        }
        Ok(())
    }
}

struct Audio {
    channels: usize,
    rate: f64,
    frames: Vec<[f32; 2]>,
    track: Arc<Track>,
    eos: bool,
    attached: bool,
}

impl Audio {
    fn configure(reader: &IMFSourceReader) -> windows_core::Result<(usize, f64)> {
        select(
            reader,
            MF_SOURCE_READER_FIRST_AUDIO_STREAM.0,
            &MFMediaType_Audio,
            &MFAudioFormat_Float,
        )?;
        Self::format(reader)
    }

    fn format(reader: &IMFSourceReader) -> windows_core::Result<(usize, f64)> {
        let stream = stream_index(MF_SOURCE_READER_FIRST_AUDIO_STREAM.0);
        // SAFETY: the reader and the media type it returns are live COM objects.
        unsafe {
            let media_type = reader.GetCurrentMediaType(stream)?;
            if media_type.GetGUID(&MF_MT_SUBTYPE)? != MFAudioFormat_Float {
                return Err(windows::Win32::Foundation::E_UNEXPECTED.into());
            }
            let channels = media_type.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)?;
            let rate = media_type.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)?;
            if channels == 0 || rate == 0 {
                return Err(windows::Win32::Foundation::E_UNEXPECTED.into());
            }
            Ok((usize::try_from(channels).unwrap_or(2), f64::from(rate)))
        }
    }

    fn open(reader: &IMFSourceReader, shared: &Arc<Shared>) -> windows_core::Result<Self> {
        let (channels, rate) = Self::configure(reader)?;
        Ok(Self {
            channels,
            rate,
            frames: Vec::new(),
            track: Track::new(Arc::clone(shared)),
            eos: false,
            attached: false,
        })
    }

    fn fill(
        &mut self,
        reader: &mut Reader,
        now: f64,
        ahead: f64,
        shared: &Shared,
        serial: Option<u64>,
    ) -> windows_core::Result<()> {
        self.track.queue().trim_before(now - AUDIO_BEHIND);
        while !self.eos && shared.timeline().seek_serial == serial {
            if self.track.queue().end_time() >= now + ahead {
                break;
            }
            let sample = reader.read_sample(MF_SOURCE_READER_FIRST_AUDIO_STREAM.0, shared)?;
            self.eos = sample.end;
            if sample.changed {
                (self.channels, self.rate) = Self::format(reader.get()?)?;
            }
            if let Some((sample, time)) = sample.data {
                audio_frames(&sample, self.channels, &mut self.frames)?;
                #[cfg(test)]
                if self
                    .frames
                    .iter()
                    .flatten()
                    .any(|sample| sample.abs() > 0.001)
                {
                    shared
                        .decoded_audio
                        .store(true, std::sync::atomic::Ordering::Release);
                }
                let mut queue = self.track.queue();
                queue.push(time, self.rate, &self.frames);
                queue.trim_before(now - AUDIO_BEHIND);
            }
        }
        Ok(())
    }

    fn set_attached(&mut self, attached: bool) {
        if attached == self.attached {
            return;
        }
        self.attached = attached;
        if attached {
            mixer::attach(&self.track);
        } else {
            mixer::detach(&self.track);
        }
    }

    fn drained(&self) -> bool {
        self.eos
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        mixer::detach(&self.track);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Prime {
    Initial,
    Seek,
    Loop,
    Recovery,
}

struct HighResTimer;

impl HighResTimer {
    fn acquire() -> Option<Self> {
        // SAFETY: balanced by timeEndPeriod(1) in Drop.
        (unsafe { timeBeginPeriod(1) } == TIMERR_NOERROR).then_some(Self)
    }
}

impl Drop for HighResTimer {
    fn drop(&mut self) {
        // SAFETY: balances the successful `timeBeginPeriod(1)` call in `HighResTimer::acquire`.
        unsafe {
            timeEndPeriod(1);
        }
    }
}

struct Session<'a> {
    shared: &'a Arc<Shared>,
    url: &'a Url,
    http: &'a HttpClient,
    hardware: bool,
    video_output: VideoOutput,
    reader: Reader,
    buffers: FrameBuffers,
    video: Option<Video>,
    audio: Option<Audio>,
    duration: f64,
    looping: bool,
    loaded: bool,
    high_res_timer: Option<HighResTimer>,
}

impl<'a> Session<'a> {
    fn open(
        url: &'a Url,
        kind: ElementKind,
        http: &'a HttpClient,
        shared: &'a Arc<Shared>,
    ) -> Result<Self, Failure> {
        let session = if kind == ElementKind::Video {
            match Self::open_with_decoder(url, kind, http, shared, true, VideoOutput::Nv12) {
                Err(failure)
                    if failure.code == MEDIA_ERR_DECODE
                        && !shared.is_stopped()
                        && !shared.has_network_error() =>
                {
                    tracing::debug!(reason = %failure.message, "Using software video decoding");
                    Self::open_with_decoder(url, kind, http, shared, false, VideoOutput::Nv12)?
                }
                result => result?,
            }
        } else {
            Self::open_with_decoder(url, kind, http, shared, false, VideoOutput::Rgb32)?
        };
        let (width, height) = session
            .video
            .as_ref()
            .map_or((0, 0), |video| (video.format.crop.2, video.format.crop.3));
        let metadata = Metadata {
            duration: session.duration,
            width,
            height,
            has_audio: session.audio.is_some(),
            has_video: session.video.is_some(),
        };
        shared.timeline().duration = session.duration;
        shared.update(|inbox| inbox.metadata = Some(metadata));
        proceed(shared)?;
        Ok(session)
    }

    fn open_with_decoder(
        url: &'a Url,
        kind: ElementKind,
        http: &'a HttpClient,
        shared: &'a Arc<Shared>,
        mut hardware: bool,
        video_output: VideoOutput,
    ) -> Result<Self, Failure> {
        let (reader, edit_offset) =
            open_reader(url, http, shared, &mut hardware, kind == ElementKind::Video)?;
        proceed(shared)?;
        let duration = duration(&reader);
        select_streams(&reader, Streams::default()).map_err(|error| unsupported(&error))?;
        let video = if kind == ElementKind::Video
            && has_stream(&reader, MF_SOURCE_READER_FIRST_VIDEO_STREAM.0)
        {
            Some(Video::open(&reader, edit_offset, video_output)?)
        } else {
            None
        };
        let video_output = video.as_ref().map_or(video_output, |stream| {
            if matches!(stream.format.pixel_format, PixelFormat::Nv12(_)) {
                VideoOutput::Nv12
            } else {
                VideoOutput::Rgb32
            }
        });
        let audio = if has_stream(&reader, MF_SOURCE_READER_FIRST_AUDIO_STREAM.0) {
            match Audio::open(&reader, shared) {
                Ok(audio) => Some(audio),
                Err(error) if video.is_some() => {
                    tracing::warn!(%error, "Media audio format could not open");
                    None
                }
                Err(error) => return Err(unsupported(&error)),
            }
        } else {
            None
        };
        let streams = Streams {
            video: video.is_some(),
            audio: audio.is_some(),
        };
        select_streams(&reader, streams).map_err(|error| unsupported(&error))?;
        if video.is_none() && audio.is_none() {
            return Err(Failure::new(
                MEDIA_ERR_SRC_NOT_SUPPORTED,
                "the media has no playable audio or video",
            ));
        }
        Ok(Self {
            shared,
            url,
            http,
            hardware,
            video_output,
            reader: Reader::new(reader),
            buffers: FrameBuffers::default(),
            video,
            audio,
            duration,
            looping: false,
            loaded: false,
            high_res_timer: None,
        })
    }

    fn restore_reader(&mut self) -> Result<(), Failure> {
        if !self.reader.is_retired() && !self.shared.source_closed() {
            return Ok(());
        }
        if let Some(video) = self.video.as_mut() {
            video.pending = None;
        }
        self.reader.retire();
        let (reader, edit_offset) = open_reader(
            self.url,
            self.http,
            self.shared,
            &mut self.hardware,
            self.video.is_some(),
        )?;
        select_streams(&reader, Streams::default()).map_err(|error| decode_error(&error))?;
        if let Some(video) = self.video.as_mut() {
            let offset = if video.time_offset > 0.0 {
                None
            } else {
                edit_offset
            };
            let mut restored = Video::open(&reader, offset, self.video_output)?;
            restored.time_offset = video.time_offset;
            *video = restored;
        }
        if let Some(audio) = self.audio.as_mut() {
            (audio.channels, audio.rate) =
                Audio::configure(&reader).map_err(|error| decode_error(&error))?;
        }
        let streams = Streams {
            video: self.video.is_some(),
            audio: self.audio.is_some(),
        };
        select_streams(&reader, streams).map_err(|error| decode_error(&error))?;
        self.reader = Reader::new(reader);
        Ok(())
    }

    fn prime(&mut self, to: f64, serial: Option<u64>, kind: Prime) -> ControlFlow<()> {
        let Some(_reading) = self.shared.begin_read(serial) else {
            return ControlFlow::Continue(());
        };
        let result = self.read_prime(to, serial, kind);
        let result = self.recover(result, to, serial, kind);
        self.shared.finish_read(serial, result)
    }

    fn read_prime(&mut self, to: f64, serial: Option<u64>, kind: Prime) -> Result<(), Failure> {
        self.restore_reader().and_then(|()| {
            self.prime_current(to, serial, kind)
                .map_err(|error| decode_error(&error))
        })
    }

    fn recover(
        &mut self,
        mut result: Result<(), Failure>,
        to: f64,
        serial: Option<u64>,
        kind: Prime,
    ) -> Result<(), Failure> {
        if let Err(failure) = &result
            && self.video_output == VideoOutput::Nv12
            && failure.code == MEDIA_ERR_DECODE
            && self.shared.timeline().seek_serial == serial
            && !self.shared.is_stopped()
            && !self.shared.has_network_error()
        {
            tracing::debug!(reason = %failure.message, "Retrying with RGB32 video output");
            self.video_output = VideoOutput::Rgb32;
            if let Some(video) = self.video.as_mut() {
                video.pending = None;
            }
            self.reader.retire();
            result = self.read_prime(to, serial, kind);
        }
        if let Err(failure) = &result
            && self.hardware
            && failure.code == MEDIA_ERR_DECODE
            && self.shared.timeline().seek_serial == serial
            && !self.shared.is_stopped()
            && !self.shared.has_network_error()
        {
            tracing::debug!(reason = %failure.message, "Retrying with software video decoding");
            self.hardware = false;
            if let Some(video) = self.video.as_mut() {
                video.pending = None;
            }
            self.reader.retire();
            return self.read_prime(to, serial, kind);
        }
        result
    }

    fn prime_current(
        &mut self,
        to: f64,
        serial: Option<u64>,
        kind: Prime,
    ) -> windows_core::Result<()> {
        if self.shared.timeline().seek_serial != serial {
            return Ok(());
        }
        let reader = &mut self.reader;
        let cutoff = to + SEEK_ROUNDING;
        let mut exact = to;
        let mut requested = to;
        if kind != Prime::Initial {
            if let Some(video) = self.video.as_mut() {
                if video.edit_offset.is_some() {
                    video.next(reader, self.shared, serial)?;
                    if self.shared.timeline().seek_serial != serial {
                        return Ok(());
                    }
                }
                if to > 0.0 && to + SEEK_BIAS < self.duration {
                    exact += video.time_offset;
                    requested = exact + SEEK_BIAS;
                }
            }
            set_position(reader.get()?, requested)?;
        }
        let mut shown = None;
        if let Some(video) = self.video.as_mut() {
            video.last = 0.0;
            video.eos = false;
            video.next(reader, self.shared, serial)?;
            if requested > exact
                && video
                    .pending
                    .as_ref()
                    .is_none_or(|sample| sample.time > cutoff)
                && self.shared.timeline().seek_serial == serial
            {
                video.pending = None;
                set_position(reader.get()?, exact)?;
                video.eos = false;
                video.next(reader, self.shared, serial)?;
            }
            while let Some(sample) = video.pending.take() {
                if shown.is_some() && sample.time > cutoff {
                    video.pending = Some(sample);
                    break;
                }
                let at_target = (sample.time - to).abs() <= SEEK_ROUNDING || sample.time > to;
                shown = Some(sample);
                if at_target {
                    break;
                }
                video.next(reader, self.shared, serial)?;
            }
        }
        if self.shared.timeline().seek_serial != serial {
            return Ok(());
        }
        self.prime_audio(to, serial, kind)?;
        if self.shared.timeline().seek_serial != serial {
            return Ok(());
        }
        let frame = shown
            .map(|sample| sample.into_frame(&mut self.buffers))
            .transpose()?;
        {
            let mut timeline = self.shared.timeline();
            if self.shared.is_stopped() || timeline.seek_serial != serial {
                return Ok(());
            }
            let mut inbox = self.shared.inbox();
            if let Some(frame) = frame {
                inbox.frame = Some(frame);
                inbox.presented += 1;
            }
            inbox.ready |= !self.loaded;
            let position = match kind {
                Prime::Initial => None,
                Prime::Recovery => Some(to),
                Prime::Seek => {
                    inbox.seeked = serial;
                    None
                }
                Prime::Loop => {
                    inbox.looped = true;
                    None
                }
            };
            drop(inbox);
            self.loaded = true;
            if let Some(position) = position {
                timeline.position = position;
            }
            timeline.resume();
        }
        self.shared.notify();
        Ok(())
    }

    fn prime_audio(
        &mut self,
        to: f64,
        serial: Option<u64>,
        kind: Prime,
    ) -> windows_core::Result<()> {
        let Some(audio) = self.audio.as_mut() else {
            return Ok(());
        };
        audio.eos = false;
        audio.track.queue().clear(to);
        if kind != Prime::Seek || self.shared.timeline().playing {
            audio.fill(&mut self.reader, to, AUDIO_PREROLL, self.shared, serial)?;
            audio.track.queue().trim_before(to);
        }
        Ok(())
    }

    fn run(&mut self, commands: &Receiver<Command>) -> ControlFlow<()> {
        self.sync_playback();
        loop {
            if self.shared.is_stopped() {
                return ControlFlow::Continue(());
            }
            let received = match self.wait() {
                Some(wait) => commands.recv_timeout(wait),
                None => commands.recv().map_err(RecvTimeoutError::from),
            };
            let first = match received {
                Ok(command) => Some(command),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return ControlFlow::Continue(()),
            };
            let mut seek = None;
            for command in first.into_iter().chain(commands.try_iter()) {
                match command {
                    Command::Seek(to, serial) => seek = Some((to, serial)),
                    Command::Loop(looping) => self.looping = looping,
                    Command::Play | Command::Pause | Command::Rate | Command::Gain => {}
                }
            }
            if self.shared.is_stopped() {
                return ControlFlow::Continue(());
            }
            if let Some((to, serial)) = seek {
                self.prime(to.min(self.duration), Some(serial), Prime::Seek)?;
            }
            self.sync_playback();
            self.step()?;
        }
    }

    fn sync_playback(&mut self) {
        let advancing = self.shared.timeline().advancing();
        if advancing {
            if self.high_res_timer.is_none() {
                self.high_res_timer = HighResTimer::acquire();
            }
        } else {
            self.high_res_timer = None;
        }
        if let Some(audio) = self.audio.as_mut() {
            audio.set_attached(advancing);
        }
    }

    fn wait(&self) -> Option<Duration> {
        let (now, rate, advancing) = {
            let timeline = self.shared.timeline();
            (timeline.now(), timeline.rate, timeline.advancing())
        };
        if !advancing {
            return None;
        }
        let video_due = self
            .video
            .as_ref()
            .and_then(|video| video.pending.as_ref())
            .map(|sample| {
                Duration::from_secs_f64(
                    ((sample.time - now) / rate.max(0.01)).clamp(0.0, MAX_STEP.as_secs_f64()),
                )
            });
        let wait = match (video_due, &self.audio) {
            (Some(due), Some(_)) => due.min(IDLE_STEP),
            (Some(due), None) => due,
            (None, _) => IDLE_STEP,
        };
        Some(wait.clamp(MIN_STEP, MAX_STEP))
    }

    fn step(&mut self) -> ControlFlow<()> {
        let (now, serial) = {
            let timeline = self.shared.timeline();
            if !timeline.advancing() {
                return ControlFlow::Continue(());
            }
            (timeline.now(), timeline.seek_serial)
        };
        {
            let Some(_reading) = self.shared.begin_read(serial) else {
                return ControlFlow::Continue(());
            };
            let result = self
                .step_current(now, serial)
                .map_err(|error| decode_error(&error));
            let result = self.recover(result, now, serial, Prime::Recovery);
            self.shared.finish_read(serial, result)?;
        }
        self.finish_step(now, serial)
    }

    fn step_current(&mut self, now: f64, serial: Option<u64>) -> windows_core::Result<()> {
        if let Some(audio) = self.audio.as_mut() {
            audio.fill(&mut self.reader, now, AUDIO_AHEAD, self.shared, serial)?;
        }
        let mut due = None;
        if let Some(video) = self.video.as_mut() {
            if video.pending.is_none() {
                video.next(&mut self.reader, self.shared, serial)?;
            }
            while video
                .pending
                .as_ref()
                .is_some_and(|sample| sample.time <= now + 0.002)
            {
                due = video.pending.take();
                video.next(&mut self.reader, self.shared, serial)?;
            }
        }
        if let Some(frame) = due
            .map(|sample| sample.into_frame(&mut self.buffers))
            .transpose()?
        {
            let timeline = self.shared.timeline();
            if self.shared.is_stopped() || timeline.seek_serial != serial {
                return Ok(());
            }
            {
                let mut inbox = self.shared.inbox();
                inbox.frame = Some(frame);
                inbox.presented += 1;
            }
            drop(timeline);
            self.shared.notify();
        }
        Ok(())
    }

    fn finish_step(&mut self, now: f64, serial: Option<u64>) -> ControlFlow<()> {
        if !self.finished(now) {
            return ControlFlow::Continue(());
        }
        let mut timeline = self.shared.timeline();
        if self.shared.is_stopped() || !timeline.advancing() || timeline.seek_serial != serial {
            return ControlFlow::Continue(());
        }
        if self.looping {
            timeline.seek(0.0, serial);
            drop(timeline);
            return self.prime(0.0, serial, Prime::Loop);
        }
        timeline.finish(self.end_time());
        self.shared.inbox().ended = true;
        drop(timeline);
        self.sync_playback();
        self.shared.notify();
        ControlFlow::Continue(())
    }

    fn end_time(&self) -> f64 {
        if self.duration.is_finite() {
            return self.duration;
        }
        let video = self.video.as_ref().map_or(0.0, |video| video.last);
        let audio = self
            .audio
            .as_ref()
            .map_or(0.0, |audio| audio.track.queue().end_time());
        video.max(audio)
    }

    fn finished(&self, now: f64) -> bool {
        if self.duration.is_finite() && now >= self.duration {
            return true;
        }
        let video_done = self
            .video
            .as_ref()
            .is_none_or(|video| video.eos && video.pending.is_none());
        let audio_done = self.audio.as_ref().is_none_or(Audio::drained);
        video_done && audio_done && now >= self.end_time()
    }
}

#[cfg(test)]
mod tests {
    use super::{Failure, HighResTimer, Shared};
    use crate::media::shared::{MEDIA_ERR_DECODE, MEDIA_ERR_NETWORK};
    use std::sync::{Arc, Mutex};

    #[test]
    fn high_res_timer_acquires_and_drops() {
        let timer = HighResTimer::acquire();
        assert!(timer.is_some());
        drop(timer);
    }

    #[test]
    fn failing_superseded_seek_discards_its_decode_and_network_errors() {
        let shared = Shared::new(Arc::new(Mutex::new(None)));
        shared.timeline().seek(2.0, Some(1));
        shared.record_network(Failure::new(MEDIA_ERR_NETWORK, "first seek read failed"));
        shared.timeline().seek(4.0, Some(2));

        let failure = Failure::new(MEDIA_ERR_DECODE, "first seek decode failed");
        assert!(shared.finish_read(Some(1), Err(failure)).is_continue());
        assert_eq!(shared.take_network(), None);
        assert_eq!(shared.inbox().error, None);
        assert!(shared.finish_read(Some(2), Ok(())).is_continue());

        let failure = Failure::new(MEDIA_ERR_DECODE, "second seek decode failed");
        assert!(shared.finish_read(Some(2), Err(failure.clone())).is_break());
        assert_eq!(shared.inbox().error, Some(failure));
    }
}
