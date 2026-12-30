// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

#[tokio::test]
async fn post_acceptance_denial_or_rate_limit_discards_the_login_connection() {
    for failure in [Failure::Denied, Failure::FloodWait(300)] {
        let vault = Arc::new(TestVault::default());
        let (actor, mut events) = account(vault.clone());
        let id = actor.id;
        let accepted = e::auth::LoginToken::Success(t::auth::LoginTokenSuccess {
            authorization: t::auth::Authorization {
                setup_password_required: false,
                otherwise_relogin_days: None,
                tmp_sessions: None,
                future_auth_token: None,
                user: user(5, true),
            }
            .into(),
        });
        let (commands, rx) = mpsc::channel(8);
        let mut starts = 0;
        let run = actor.run_with_transport(rx, |session, _, _| {
            starts += 1;
            Wire::fixture_active(
                session,
                scripted(vec![
                    (
                        f::auth::ExportLoginToken::CONSTRUCTOR_ID,
                        Ok(accepted.to_bytes()),
                    ),
                    (
                        f::users::GetUsers::CONSTRUCTOR_ID,
                        Ok(vec![user(5, true)].to_bytes()),
                    ),
                    (
                        f::updates::GetState::CONSTRUCTOR_ID,
                        Err(RpcFailure::Other(failure)),
                    ),
                ]),
            )
        });
        let ui = async move {
            assert!(matches!(
                events.recv().await,
                Some(Event::Auth(Auth::Offline))
            ));
            commands.send(disconnected(Command::Connect)).await.unwrap();
            assert!(matches!(
                events.recv().await,
                Some(Event::Auth(Auth::Login))
            ));
            commands.send(disconnected(Command::LoginQr)).await.unwrap();
            assert!(matches!(
                events.recv().await,
                Some(Event::Auth(Auth::Offline))
            ));
            assert!(
                matches!(events.recv().await, Some(Event::LoginFailed(error)) if error == failure)
            );
            commands.send(disconnected(Command::LoginQr)).await.unwrap();
            assert!(matches!(
                events.recv().await,
                Some(Event::Failed(Failure::Offline))
            ));
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            let (result, ()) = tokio::join!(run, ui);
            result.unwrap();
        })
        .await
        .unwrap();
        assert_eq!(starts, 1);
        assert!(vault.load(id, Record::Session).unwrap().is_none());
        assert!(vault.load(id, Record::Owner).unwrap().is_none());
        if matches!(failure, Failure::FloodWait(_)) {
            assert!(matches!(
                Outbox::open(vault, id).unwrap().check_wait(),
                Err(Failure::FloodWait(_))
            ));
        }
    }
}
