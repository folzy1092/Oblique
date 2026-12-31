use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use grammers_client::tl;
use grammers_session::Session;
use grammers_session::types::{PeerId, PeerInfo, UpdateState, UpdatesState};
use grammers_session::updates::UpdatesLike;
use qrcode::{Color, QrCode};
use zeroize::{Zeroize, Zeroizing};

use crate::account::LoginControl;
use crate::wire::{RpcFailure, Wire};
use crate::{Credentials, Failure, QrImage};

// Keep the generated TL requests private and clear their owned login fields
// on *all* exits, including cancellation while a request is in flight.
struct Sensitive<T>(T, fn(&mut T));

impl<T> Drop for Sensitive<T> {
    fn drop(&mut self) {
        (self.1)(&mut self.0);
    }
}

pub(crate) struct PhoneChallenge {
    phone: Zeroizing<String>,
    hash: Zeroizing<String>,
}

pub(crate) enum Step {
    Code(PhoneChallenge),
    Qr(QrImage),
    Password,
    Accepted(i64),
}

pub(crate) enum Proof {
    Restore,
    SignedIn(i64),
    Password,
}

fn accepted(auth: tl::enums::auth::Authorization) -> Result<Step, Failure> {
    match auth {
        tl::enums::auth::Authorization::Authorization(mut auth) => {
            auth.future_auth_token.zeroize();
            match auth.user {
                tl::enums::User::User(user)
                    if user.is_self
                        && !user.bot
                        && !user.deleted
                        && !user.min
                        && PeerId::user(user.id).is_some() =>
                {
                    Ok(Step::Accepted(user.id))
                }
                _ => Err(Failure::Identity),
            }
        }
        tl::enums::auth::Authorization::SignUpRequired(_) => Err(Failure::Unsupported),
    }
}

pub(crate) async fn request_code(
    wire: &Wire,
    credentials: &Credentials,
    phone: Zeroizing<String>,
    login: &LoginControl,
) -> Result<Step, Failure> {
    use tl::enums::auth::{SentCode, SentCodeType};
    let request = tl::functions::auth::SendCode {
        phone_number: phone.to_string(),
        api_id: credentials.id,
        api_hash: credentials.hash.to_string(),
        settings: tl::types::CodeSettings {
            allow_flashcall: false,
            current_number: false,
            allow_app_hash: false,
            allow_missed_call: false,
            allow_firebase: false,
            unknown_number: false,
            logout_tokens: None,
            token: None,
            app_sandbox: None,
        }
        .into(),
    };
    let request = Sensitive(request, |r| {
        r.phone_number.zeroize();
        r.api_hash.zeroize();
    });
    let result = match wire.invoke(&request.0).await {
        Err(RpcFailure::Migrate(dc)) => {
            login.check()?;
            wire.migrate(dc).await?;
            login.check()?;
            wire.invoke(&request.0).await
        }
        result => result,
    };
    match result? {
        SentCode::Code(code) => {
            let hash = Zeroizing::new(code.phone_code_hash);
            if hash.is_empty() || hash.len() > 1024 {
                return Err(Failure::Protocol);
            }
            if !matches!(
                code.r#type,
                SentCodeType::App(_)
                    | SentCodeType::Sms(_)
                    | SentCodeType::Call(_)
                    | SentCodeType::SmsWord(_)
                    | SentCodeType::SmsPhrase(_)
            ) {
                return Err(Failure::Unsupported);
            }
            Ok(Step::Code(PhoneChallenge { phone, hash }))
        }
        SentCode::Success(success) => accepted(success.authorization),
        SentCode::PaymentRequired(_) => Err(Failure::Unsupported),
    }
}

impl PhoneChallenge {
    pub(crate) async fn submit(&self, wire: &Wire, code: String) -> Result<Step, Failure> {
        let request = tl::functions::auth::SignIn {
            phone_number: self.phone.to_string(),
            phone_code_hash: self.hash.to_string(),
            phone_code: Some(code),
            email_verification: None,
        };
        let request = Sensitive(request, |r| {
            r.phone_number.zeroize();
            r.phone_code_hash.zeroize();
            r.phone_code.zeroize();
        });
        let result = wire.invoke(&request.0).await;
        match result {
            Ok(auth) => accepted(auth),
            Err(RpcFailure::Password) => Ok(Step::Password),
            Err(e) => Err(e.into()),
        }
    }

    pub(crate) async fn cancel(&self, wire: &Wire) -> Result<(), Failure> {
        let request = tl::functions::auth::CancelCode {
            phone_number: self.phone.to_string(),
            phone_code_hash: self.hash.to_string(),
        };
        let request = Sensitive(request, |r| {
            r.phone_number.zeroize();
            r.phone_code_hash.zeroize();
        });
        let result = wire.invoke(&request.0).await;
        if result? {
            Ok(())
        } else {
            Err(Failure::Denied)
        }
    }
}

pub(crate) fn refresh_requested(update: &UpdatesLike) -> bool {
    use tl::enums::{Update, Updates};
    let UpdatesLike::Updates(update) = update else {
        return false;
    };
    match update {
        Updates::UpdateShort(data) => matches!(data.update, Update::LoginToken),
        Updates::Updates(data) => data.updates.iter().any(|u| matches!(u, Update::LoginToken)),
        Updates::Combined(data) => data.updates.iter().any(|u| matches!(u, Update::LoginToken)),
        _ => false,
    }
}

// A QR is only a display hint. The server still decides whether the sign-in
// is valid. Consult its clock only if the locally computed lifetime is invalid.
async fn login_image(
    wire: &Wire,
    login: &LoginControl,
    token: tl::types::auth::LoginToken,
) -> Result<QrImage, Failure> {
    let bytes = Zeroizing::new(token.token);
    if bytes.is_empty() || bytes.len() > 1024 {
        return Err(Failure::Protocol);
    }
    if token.expires <= 0 {
        return Err(Failure::Expired);
    }
    let expires = UNIX_EPOCH + Duration::from_secs(token.expires as u64);
    let observed = std::time::Instant::now();
    let local = SystemTime::now();
    if let Ok(remaining) = expires.duration_since(local)
        && !remaining.is_zero()
        && remaining <= Duration::from_secs(120)
    {
        return qr_image(&bytes, expires, observed + remaining);
    }

    login.check()?;
    let started = std::time::Instant::now();
    let tl::enums::Config::Config(mut config) =
        wire.invoke(&tl::functions::help::GetConfig {}).await?;
    config.autologin_token.zeroize();
    login.check()?;
    if config.date <= 0 || config.expires <= config.date {
        return Err(Failure::Protocol);
    }
    // Count the whole round trip and the server timestamp's second of
    // uncertainty against the displayed lifetime. Never synthesize a TTL.
    let ttl = i64::from(token.expires) - i64::from(config.date);
    if ttl <= 1 {
        return Err(Failure::Expired);
    }
    if ttl > 120 {
        return Err(Failure::Protocol);
    }
    let deadline = started + Duration::from_secs((ttl - 1) as u64);
    let remaining = deadline
        .checked_duration_since(std::time::Instant::now())
        .ok_or(Failure::Expired)?;
    qr_image(&bytes, SystemTime::now() + remaining, deadline)
}

fn qr_image(
    bytes: &[u8],
    expires: SystemTime,
    deadline: std::time::Instant,
) -> Result<QrImage, Failure> {
    let remaining = deadline
        .checked_duration_since(std::time::Instant::now())
        .ok_or(Failure::Expired)?;
    if remaining.is_zero() || expires <= SystemTime::now() {
        return Err(Failure::Expired);
    }
    if remaining > Duration::from_secs(120) {
        return Err(Failure::Protocol);
    }
    let mut uri = Zeroizing::new(String::from("tg://login?token="));
    URL_SAFE_NO_PAD.encode_string(bytes, &mut uri);
    let qr = QrCode::new(uri.as_bytes()).map_err(|_| Failure::Protocol)?;
    // Four light modules around the symbol are part of the rendering contract.
    let side = qr.width() + 8;
    let mut pixels = Zeroizing::new(vec![0; side * side]);
    for y in 0..qr.width() {
        for x in 0..qr.width() {
            pixels[(y + 4) * side + x + 4] = u8::from(qr[(x, y)] == Color::Dark);
        }
    }
    Ok(QrImage {
        side,
        pixels,
        expires,
        deadline,
    })
}

pub(crate) async fn qr(
    wire: &Wire,
    credentials: &Credentials,
    login: &LoginControl,
) -> Result<Step, Failure> {
    use tl::enums::auth::LoginToken;
    let request = tl::functions::auth::ExportLoginToken {
        api_id: credentials.id,
        api_hash: credentials.hash.to_string(),
        // Other slots' user IDs stay inside the store. Enforce uniqueness
        // locally and atomically for every login route, including 2FA.
        except_ids: vec![],
    };
    let request = Sensitive(request, |r| r.api_hash.zeroize());
    let result = wire.invoke(&request.0).await;
    let result = match result {
        Ok(LoginToken::MigrateTo(migration)) => {
            let import = Sensitive(
                tl::functions::auth::ImportLoginToken {
                    token: migration.token,
                },
                |r| r.token.zeroize(),
            );
            if import.0.token.is_empty() || import.0.token.len() > 1024 {
                return Err(Failure::Protocol);
            }
            login.check()?;
            wire.migrate(migration.dc_id).await?;
            login.check()?;
            wire.invoke(&import.0).await
        }
        result => result,
    };
    match result {
        Ok(LoginToken::Token(token)) => Ok(Step::Qr(login_image(wire, login, token).await?)),
        Ok(LoginToken::Success(success)) => accepted(success.authorization),
        Ok(LoginToken::MigrateTo(_)) => Err(Failure::Protocol),
        Err(RpcFailure::Password) => Ok(Step::Password),
        Err(e) => Err(e.into()),
    }
}

/// Re-query the account after login and on resume. A stale account slot may
/// never be used to authorize a different user or inherit its outbox. Also
/// tells whether the account has Premium.
pub(crate) async fn verify(
    wire: &Wire,
    proof: Proof,
    login: &LoginControl,
) -> Result<(i64, bool), Failure> {
    let local = wire.session.owner()?;
    if matches!(proof, Proof::Restore) && local.is_none() {
        return Err(Failure::Identity);
    }
    let mut users = wire
        .invoke(&tl::functions::users::GetUsers {
            id: vec![tl::enums::InputUser::UserSelf],
        })
        .await?;
    if users.len() != 1 {
        return Err(Failure::Identity);
    }
    let Some(tl::enums::User::User(user)) = users.pop() else {
        return Err(Failure::Identity);
    };
    if !user.is_self
        || user.bot
        || user.deleted
        || user.min
        || PeerId::user(user.id).is_none()
        || local.is_some_and(|id| id != user.id)
        || matches!(proof, Proof::SignedIn(expected) if expected != user.id)
    {
        return Err(Failure::Identity);
    }
    // A reply can be ready on the same poll that received cancellation.
    login.check()?;
    wire.session.cache_peer(PeerInfo::from(&user)).await?;
    if !matches!(proof, Proof::Restore) {
        login.check()?;
        let tl::enums::updates::State::State(state) =
            wire.invoke(&tl::functions::updates::GetState {}).await?;
        wire.session
            .set_update_state(UpdateState::All(UpdatesState {
                pts: state.pts,
                qts: state.qts,
                date: state.date,
                seq: state.seq,
                channels: Vec::new(),
            }))
            .await?;
    }
    Ok((user.id, user.premium))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qr_code_has_quiet_zone_bounds_and_expiry() {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i32;
        let image_at = |expires: i32| {
            qr_image(
                &[1; 32],
                UNIX_EPOCH + Duration::from_secs(expires as u64),
                std::time::Instant::now() + Duration::from_secs((expires - now).max(0) as u64),
            )
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let moved_clock = SystemTime::now() + Duration::from_secs(50);
        assert_eq!(
            qr_image(&[1; 32], moved_clock, deadline).unwrap().deadline,
            deadline
        );
        assert!(matches!(
            qr_image(&[1; 32], moved_clock, std::time::Instant::now()),
            Err(Failure::Expired)
        ));
        assert!(matches!(image_at(now - 5), Err(Failure::Expired)));
        assert!(matches!(image_at(now + 300), Err(Failure::Protocol)));
        let image = image_at(now + 20).unwrap();
        let side = image.size();
        assert!(image.dark(4, 4));
        assert!(!image.dark(usize::MAX, 0));
        assert!(!image.dark(0, usize::MAX));
        for i in 0..side {
            assert!(
                !(image.dark(i, 3)
                    || image.dark(3, i)
                    || image.dark(side - 4, i)
                    || image.dark(i, side - 4))
            );
        }
    }
}
