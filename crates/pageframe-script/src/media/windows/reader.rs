use std::mem::ManuallyDrop;
use std::sync::Arc;

use num_traits::ToPrimitive;
use url::Url;
use windows::Win32::Foundation::{E_ABORT, E_FAIL};
use windows::Win32::Media::MediaFoundation::{
    IMFAttributes, IMFMediaSource, IMFSample, IMFSourceReader, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
    MF_OBJECT_INVALID, MF_PD_DURATION, MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS,
    MF_RESOLUTION_CONTENT_DOES_NOT_HAVE_TO_MATCH_EXTENSION_OR_MIME_TYPE, MF_RESOLUTION_MEDIASOURCE,
    MF_RESOLUTION_READ, MF_SOURCE_READER_ALL_STREAMS, MF_SOURCE_READER_D3D_MANAGER,
    MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING,
    MF_SOURCE_READER_FIRST_AUDIO_STREAM, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
    MF_SOURCE_READER_MEDIASOURCE, MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED,
    MF_SOURCE_READERF_ENDOFSTREAM, MF_SOURCE_READERF_ERROR, MFCreateAttributes,
    MFCreateMFByteStreamOnStream, MFCreateMediaType, MFCreateSourceReaderFromMediaSource,
    MFCreateSourceResolver,
};
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0, PropVariantClear,
};
use windows::Win32::System::Variant::{VT_I8, VT_UI8};
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows_core::{GUID, HSTRING, Interface};

use super::hardware::device_manager;
use super::{Failure, MEDIA_ERR_SRC_NOT_SUPPORTED, Shared, proceed, source, stream, unsupported};
use crate::http::HttpClient;
use crate::media::mp4::initial_video_offset;

const TICKS: f64 = 10_000_000.0;

pub(super) fn stream_index(index: i32) -> u32 {
    index.cast_unsigned()
}

fn seconds(ticks: i64) -> f64 {
    ticks.to_f64().unwrap_or(0.0) / TICKS
}

fn reader_attributes(hardware: bool) -> windows_core::Result<IMFAttributes> {
    // SAFETY: the out pointer outlives the call and the attributes object is live.
    unsafe {
        let mut attributes = None;
        MFCreateAttributes(&raw mut attributes, 3)?;
        let attributes = attributes.ok_or_else(|| windows_core::Error::from(E_FAIL))?;
        if hardware {
            let manager = device_manager()?;
            attributes.SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, &manager)?;
            attributes.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
            attributes.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
        } else {
            attributes.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
        }
        Ok(attributes)
    }
}

pub(super) fn open_reader(
    url: &Url,
    http: &HttpClient,
    shared: &Arc<Shared>,
    hardware: &mut bool,
    inspect_video: bool,
) -> Result<(IMFSourceReader, Option<f64>), Failure> {
    let mut source = source::open(url, http, shared)?;
    let extension = source::sniff_extension(source.as_mut(), url);
    let offset = if inspect_video && matches!(extension, ".mp4" | ".mov") {
        initial_video_offset(source.as_mut())
    } else {
        None
    };
    let hint = HSTRING::from(format!("media{extension}"));
    proceed(shared)?;
    let stream = stream::SourceStream::wrap(source, Arc::clone(shared));
    let flags = MF_RESOLUTION_MEDIASOURCE.0
        | MF_RESOLUTION_CONTENT_DOES_NOT_HAVE_TO_MATCH_EXTENSION_OR_MIME_TYPE.0
        | MF_RESOLUTION_READ.0;
    // SAFETY: `stream`, `hint` and the out pointers outlive each call on live objects.
    unsafe {
        let bytes = MFCreateMFByteStreamOnStream(&stream).map_err(|error| unsupported(&error))?;
        let resolver = MFCreateSourceResolver().map_err(|error| unsupported(&error))?;
        let mut kind = MF_OBJECT_INVALID;
        let mut object = None;
        resolver
            .CreateObjectFromByteStream(
                &bytes,
                &hint,
                flags.cast_unsigned(),
                None::<&IPropertyStore>,
                &raw mut kind,
                &raw mut object,
            )
            .map_err(|error| unsupported(&error))?;
        let media: IMFMediaSource = object
            .ok_or_else(|| Failure::new(MEDIA_ERR_SRC_NOT_SUPPORTED, "no media source"))?
            .cast()
            .map_err(|error| unsupported(&error))?;
        let attributes = match reader_attributes(*hardware) {
            Err(error) if *hardware => {
                tracing::debug!(%error, "D3D11 video decoding unavailable");
                *hardware = false;
                reader_attributes(false)
            }
            result => result,
        };
        let attributes = match attributes {
            Ok(attributes) => attributes,
            Err(error) => {
                let _ = media.Shutdown();
                return Err(unsupported(&error));
            }
        };
        let reader = match MFCreateSourceReaderFromMediaSource(&media, &attributes) {
            Err(error) if *hardware => {
                tracing::debug!(%error, "D3D11 source reader unavailable");
                *hardware = false;
                reader_attributes(false)
                    .and_then(|attributes| MFCreateSourceReaderFromMediaSource(&media, &attributes))
            }
            result => result,
        };
        match reader {
            Ok(reader) => Ok((reader, offset)),
            Err(error) => {
                if let Err(shutdown) = media.Shutdown() {
                    tracing::warn!(%shutdown, "Media source shutdown failed after reader creation failed");
                }
                Err(unsupported(&error))
            }
        }
    }
}

pub(super) fn select(
    reader: &IMFSourceReader,
    stream: i32,
    major: &GUID,
    subtype: &GUID,
) -> windows_core::Result<()> {
    // SAFETY: the reader is live and the GUID references outlive each call.
    unsafe {
        let media_type = MFCreateMediaType()?;
        media_type.SetGUID(&MF_MT_MAJOR_TYPE, major)?;
        media_type.SetGUID(&MF_MT_SUBTYPE, subtype)?;
        reader.SetCurrentMediaType(stream_index(stream), None, &media_type)
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Streams {
    pub(super) video: bool,
    pub(super) audio: bool,
}

pub(super) fn select_streams(
    reader: &IMFSourceReader,
    streams: Streams,
) -> windows_core::Result<()> {
    // SAFETY: the reader is a live IMFSourceReader owned by this thread.
    unsafe {
        reader.SetStreamSelection(stream_index(MF_SOURCE_READER_ALL_STREAMS.0), false)?;
        if streams.video {
            reader.SetStreamSelection(stream_index(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0), true)?;
        }
        if streams.audio {
            reader.SetStreamSelection(stream_index(MF_SOURCE_READER_FIRST_AUDIO_STREAM.0), true)?;
        }
        Ok(())
    }
}

pub(super) fn has_stream(reader: &IMFSourceReader, stream: i32) -> bool {
    // SAFETY: the reader is a live IMFSourceReader owned by this thread.
    unsafe { reader.GetNativeMediaType(stream_index(stream), 0).is_ok() }
}

pub(super) fn duration(reader: &IMFSourceReader) -> f64 {
    // SAFETY: the reader is live; the PROPVARIANT is read by its tag, then cleared.
    unsafe {
        let Ok(mut value) = reader.GetPresentationAttribute(
            stream_index(MF_SOURCE_READER_MEDIASOURCE.0),
            &MF_PD_DURATION,
        ) else {
            return f64::INFINITY;
        };
        let inner = &value.Anonymous.Anonymous;
        let result = if inner.vt == VT_UI8 {
            inner.Anonymous.uhVal.to_f64().unwrap_or(0.0) / TICKS
        } else {
            f64::INFINITY
        };
        let _ = PropVariantClear(&raw mut value);
        if result > 0.0 { result } else { f64::INFINITY }
    }
}

pub(super) fn set_position(reader: &IMFSourceReader, seconds: f64) -> windows_core::Result<()> {
    let ticks = (seconds * TICKS)
        .round()
        .to_i64()
        .ok_or_else(|| windows_core::Error::from(windows::Win32::Foundation::E_INVALIDARG))?;
    let value = PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_I8,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: PROPVARIANT_0_0_0 { hVal: ticks },
            }),
        },
    };
    // SAFETY: `value` is a VT_I8 PROPVARIANT that outlives the call and owns nothing.
    unsafe { reader.SetCurrentPosition(&GUID::zeroed(), &raw const value) }
}

pub(super) struct Sample {
    pub(super) data: Option<(IMFSample, f64)>,
    pub(super) changed: bool,
    pub(super) end: bool,
}

pub(super) struct Reader(Option<IMFSourceReader>);

impl Reader {
    pub(super) fn new(reader: IMFSourceReader) -> Self {
        Self(Some(reader))
    }

    pub(super) fn retire(&mut self) {
        self.0 = None;
    }

    pub(super) fn is_retired(&self) -> bool {
        self.0.is_none()
    }

    pub(super) fn get(&self) -> windows_core::Result<&IMFSourceReader> {
        self.0.as_ref().ok_or_else(|| E_FAIL.into())
    }

    pub(super) fn read_sample(
        &mut self,
        stream: i32,
        shared: &Shared,
    ) -> windows_core::Result<Sample> {
        if shared.is_stopped() || shared.read_interrupted() {
            return Err(E_ABORT.into());
        }
        let reader = self.get()?;
        let mut flags = 0_u32;
        let mut time = 0_i64;
        let mut sample = None;
        // SAFETY: the out pointers are locals that outlive the synchronous ReadSample call.
        let result = unsafe {
            reader.ReadSample(
                stream_index(stream),
                0,
                None,
                Some(&raw mut flags),
                Some(&raw mut time),
                Some(&raw mut sample),
            )
        };
        let flags = flags.cast_signed();
        if flags & MF_SOURCE_READERF_ERROR.0 != 0 {
            self.0 = None;
            return result.and(Err(E_FAIL.into()));
        }
        result?;
        Ok(Sample {
            data: sample.map(|sample| (sample, seconds(time))),
            changed: flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 != 0,
            end: flags & MF_SOURCE_READERF_ENDOFSTREAM.0 != 0,
        })
    }
}
