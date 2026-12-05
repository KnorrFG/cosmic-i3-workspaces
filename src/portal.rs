use std::{
    fs,
    io::{ErrorKind, Write},
    os::unix::{fs::OpenOptionsExt, net::UnixStream},
};

use anyhow::{Context, Result, bail};
use ashpd::desktop::{
    PersistMode,
    remote_desktop::{ConnectToEISOptions, DeviceType, RemoteDesktop, SelectDevicesOptions},
};
use futures_util::StreamExt;
use reis::{
    PendingRequestResult, ei,
    event::{DeviceCapability, EiEvent, EiEventConverter},
    tokio::{EiEventStream, ei_handshake},
};
use rustix::time::{ClockId, clock_gettime};

#[tokio::main(flavor = "current_thread")]
pub async fn tap_keys(keys: [u32; 2]) -> Result<()> {
    let token_path = crate::get_config_dir()?.join("cosmic-workspace-focus/restore-token");
    let saved_token = match fs::read_to_string(&token_path) {
        Ok(token) => Some(token),
        Err(err) if err.kind() == ErrorKind::NotFound => None, // First run.
        Err(err) => return Err(err).with_context(|| format!("Reading {}", token_path.display())),
    };
    let portal = RemoteDesktop::new().await?;
    let session = portal.create_session(Default::default()).await?;
    portal
        .select_devices(
            &session,
            SelectDevicesOptions::default()
                .set_devices(Some(DeviceType::Keyboard.into()))
                .set_persist_mode(PersistMode::ExplicitlyRevoked)
                .set_restore_token(saved_token.as_deref().map(str::trim)),
        )
        .await?;
    let response = portal
        .start(&session, None, Default::default())
        .await?
        .response()
        .context("Keyboard input permission was not granted")?;
    if let Some(token) = response.restore_token() {
        fs::create_dir_all(token_path.parent().expect("Token path has a parent"))?;
        let mut file = fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(&token_path)
            .with_context(|| format!("Opening {}", token_path.display()))?;
        file.write_all(token.as_bytes())?;
    }

    let fd = portal
        .connect_to_eis(&session, ConnectToEISOptions::default())
        .await?;
    let context = ei::Context::new(UnixStream::from(fd))?;
    let mut stream = EiEventStream::new(context.clone())?;
    let handshake = ei_handshake(
        &mut stream,
        "cosmic-workspace-focus",
        ei::handshake::ContextType::Sender,
    )
    .await?;
    let mut events = EiEventConverter::new(&context, handshake);
    let conn = events.connection().clone();
    let device = loop {
        if let Some(event) = events.next_event() {
            match event {
                EiEvent::SeatAdded(event) => {
                    event
                        .seat
                        .bind_capabilities(DeviceCapability::Keyboard.into());
                    conn.flush()?;
                }
                EiEvent::DeviceResumed(event)
                    if event.device.has_capability(DeviceCapability::Keyboard) =>
                {
                    break event.device;
                }
                _ => {} // Other events do not make a keyboard device ready.
            }
        } else {
            events.handle_event(get_next_event(&mut stream).await?)?;
        }
    };
    let keyboard = device
        .interface::<ei::Keyboard>()
        .expect("Keyboard device lacks keyboard interface");
    let serial = conn.serial();
    device.device().start_emulating(0, serial);
    for key in keys {
        for state in [
            ei::keyboard::KeyState::Press,
            ei::keyboard::KeyState::Released,
        ] {
            keyboard.key(key, state);
            let time = clock_gettime(ClockId::Monotonic);
            let micros = time.tv_sec as u64 * 1_000_000 + time.tv_nsec as u64 / 1_000;
            device.device().frame(serial, micros);
        }
    }
    device.device().stop_emulating(serial);
    // Confirm the compositor consumed the input before dropping the socket.
    let callback = conn.connection().sync(1);
    conn.flush()?;
    loop {
        if let ei::Event::Callback(proxy, ei::callback::Event::Done { .. }) =
            get_next_event(&mut stream).await?
            && proxy == callback
        {
            return Ok(());
        }
    }
}

async fn get_next_event(stream: &mut EiEventStream) -> Result<ei::Event> {
    match stream
        .next()
        .await
        .context("The compositor closed the input connection")??
    {
        PendingRequestResult::Request(event) => Ok(event),
        PendingRequestResult::ParseError(err) => Err(err.into()),
        PendingRequestResult::InvalidObject(id) => bail!("Input event for unknown object {id:?}"),
    }
}
