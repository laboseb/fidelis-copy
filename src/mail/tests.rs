//! Essais de l'envoi par email. Les essais réels demandent FIDELIS_MAIL_TESTS=1 et le serveur SMTP
//! de test (2525 sans chiffrement, 2587 STARTTLS, 2465 TLS ; compte fidelis@test.local).
use super::*;
use crate::engine::{run_task, HashAlgo, Mode, Progress, TaskSpec};

#[test]
fn recipients_and_domains() {
    let v = parse_recipients("a@toto-entreprise.fr; b@gmail.com,\n c@filiale.toto-entreprise.fr").unwrap();
    assert_eq!(v.len(), 3);
    assert!(parse_recipients("pas une adresse").is_err());
    assert!(parse_recipients(" ; ").is_err());
    let d = vec!["toto-entreprise.fr".to_string()];
    assert!(in_domains("a@toto-entreprise.fr", &d));
    assert!(in_domains("a@FILIALE.toto-entreprise.fr", &d));
    assert!(!in_domains("a@faux-toto-entreprise.fr", &d));
    assert!(!in_domains("a@gmail.com", &d));
    assert!(in_domains("a@gmail.com", &[]));
    assert_eq!(When::parse("erreur"), Some(When::OnError));
    assert_eq!(Security::parse("STARTTLS"), Some(Security::StartTls));
    assert_eq!(MailOptions::default().when, When::Never);
}

fn account(name: &str, port: u16, sec: Security, user: &str) -> Account {
    Account { name: name.into(), preset: 6, host: "localhost".into(), port, security: sec, user: user.into(), from: "fidelis@test.local".into(), insecure_tls: false }
}

fn mails() -> Vec<String> {
    let mut v: Vec<_> = std::fs::read_dir("/tmp/smtp/mails").map(|r| r.flatten().map(|e| e.path()).collect()).unwrap_or_default();
    v.sort();
    v.iter().map(|p| std::fs::read_to_string(p).unwrap_or_default()).collect()
}

/// Sécurité des envois puis envois réels : un seul essai, car tous deux modifient les paramètres.
#[test]
fn security_and_real_sending() {
    let home = crate::test_home();

    // --- Domaines autorisés et mot de passe interne (défaut « #fgjh# ») ---
    assert!(internal_is_default());
    assert!(check_internal("#fgjh#"));
    assert!(!check_internal("mauvais"));
    assert!(set_domains("mauvais", "toto-entreprise.fr").is_err());
    assert!(set_domains("#fgjh#", "pas-un-domaine").is_err());
    set_domains("#fgjh#", "@toto-entreprise.fr; test.local").unwrap();
    assert_eq!(allowed_domains(), vec!["toto-entreprise.fr".to_string(), "test.local".to_string()]);
    // Un enregistrement ordinaire des paramètres ne touche pas aux réglages de sécurité.
    let mut s = crate::settings::load_settings();
    s.mail_domains = String::new();
    crate::settings::save_settings(&s).unwrap();
    assert_eq!(allowed_domains().len(), 2);

    let mut o = MailOptions { when: When::Always, to: "chef@toto-entreprise.fr; moi@gmail.com".into(), ..Default::default() };
    assert_eq!(outside(&o.to), vec!["moi@gmail.com".to_string()]);
    assert!(check_recipients(&o).is_err());
    assert!(authorize_external(&mut o, "faux").is_err());
    authorize_external(&mut o, "#fgjh#").unwrap();
    assert!(check_recipients(&o).is_ok());
    // Changer les destinataires annule l'autorisation.
    o.to = "chef@toto-entreprise.fr; autre@gmail.com".into();
    assert!(check_recipients(&o).is_err());
    // Nouveau mot de passe interne : l'ancien ne vaut plus, les anciennes autorisations non plus.
    let mut o2 = MailOptions { to: "x@gmail.com".into(), ..Default::default() };
    authorize_external(&mut o2, "#fgjh#").unwrap();
    assert!(set_internal("faux", "NouveauSecret").is_err());
    assert!(set_internal("#fgjh#", "court").is_err());
    set_internal("#fgjh#", "NouveauSecret").unwrap();
    assert!(!internal_is_default());
    assert!(!check_internal("#fgjh#"));
    assert!(check_recipients(&o2).is_err());
    set_internal("NouveauSecret", "#fgjh#").unwrap();

    // Stratégie de groupe simulée : domaines et mot de passe imposés.
    std::env::set_var("FIDELIS_TEST_POLICY", r#"{"MailAllowedDomains":"impose.fr","MailInternalPasswordSha256":"9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"}"#);
    assert_eq!(allowed_domains(), vec!["impose.fr".to_string()]);
    assert!(check_internal("test"));
    assert!(set_domains("test", "autre.fr").is_err());
    assert!(set_internal("test", "autrechose").is_err());
    std::env::remove_var("FIDELIS_TEST_POLICY");

    // --- Comptes ---
    let a = account("Essai TLS", 2465, Security::SslTls, "fidelis@test.local");
    save_account("", &a, Some("Mot2Passe!")).unwrap();
    assert!(has_password(&a));
    assert!(save_account("", &a, None).is_err(), "nom en double");
    let mut b = a.clone();
    b.name = "Essai TLS renommé".into();
    save_account("Essai TLS", &b, None).unwrap();
    assert!(has_password(&b));
    assert!(!has_password(&a));
    delete_account("Essai TLS renommé").unwrap();
    assert!(!has_password(&b));
    assert!(load_user_accounts().is_empty());

    if std::env::var("FIDELIS_MAIL_TESTS").as_deref() != Ok("1") {
        eprintln!("Envois réels ignorés (FIDELIS_MAIL_TESTS=1 pour les lancer).");
        set_domains("#fgjh#", "").unwrap();
        return;
    }
    let _ = std::fs::remove_dir_all("/tmp/smtp/mails");
    std::fs::create_dir_all("/tmp/smtp/mails").unwrap();

    // Certificat inconnu : refus clair, puis accepté avec l'autorité de test.
    std::env::remove_var("FIDELIS_MAIL_TEST_CA");
    let tls = account("TLS", 2465, Security::SslTls, "fidelis@test.local");
    let e = send_test(&tls, "Mot2Passe!", "dest@test.local", false).unwrap_err();
    assert!(e.contains("certificat"), "{e}");
    let mut insecure = tls.clone();
    insecure.insecure_tls = true;
    send_test(&insecure, "Mot2Passe!", "dest@test.local", false).unwrap();
    std::env::set_var("FIDELIS_MAIL_TEST_CA", "/tmp/smtp/ca.pem");
    send_test(&tls, "Mot2Passe!", "dest@test.local", false).unwrap();
    let e = send_test(&tls, "mauvais", "dest@test.local", false).unwrap_err();
    assert!(e.starts_with("Identifiant ou mot de passe refusé"), "{e}");
    let st = account("STARTTLS", 2587, Security::StartTls, "fidelis@test.local");
    send_test(&st, "Mot2Passe!", "dest@test.local", false).unwrap();
    let relay = account("Relais", 2525, Security::None, "");
    send_test(&relay, "", "dest@test.local", false).unwrap();
    // Hors domaine : bloqué tant que ce n'est pas déverrouillé.
    assert!(send_test(&relay, "", "quelqu-un@gmail.com", false).is_err());
    send_test(&relay, "", "quelqu-un@gmail.com", true).unwrap();
    assert_eq!(mails().len(), 5);
    assert!(mails()[0].contains("Subject: [Fidelis Copy] Email d'essai") || mails()[0].contains("Email d'essai"));

    // --- Rapport après une vraie copie ---
    save_account("", &st, Some("Mot2Passe!")).unwrap();
    let work = home.join("mail-copie");
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(work.join("src/sous")).unwrap();
    std::fs::write(work.join("src/a.txt"), b"bonjour").unwrap();
    std::fs::write(work.join("src/sous/b.bin"), vec![7u8; 300_000]).unwrap();
    let mut t = TaskSpec {
        name: "Sauvegarde Atelier".into(),
        sources: vec![work.join("src")],
        dest: work.join("dst"),
        mode: Mode::All,
        algo: HashAlgo::Sha256,
        archive: false,
        ..Default::default()
    };
    t.mail = MailOptions { when: When::Always, account: "STARTTLS".into(), to: "chef@test.local".into(), attach_html: true, attach_zip: true, external_seal: String::new() };
    let mut sum = run_task(&t, Progress::new(), &work.join("data"), &work.join("arch")).unwrap();
    let status = after_run(&mut sum).unwrap();
    assert!(status.starts_with("Email envoyé à chef@test.local"), "{status}");
    assert_eq!(crate::engine::report::load_summary(&sum.run_dir).unwrap().mail_status, status);
    assert!(sum.run_dir.join("envoi-email.txt").is_file());
    let last = mails().pop().unwrap();
    assert!(last.contains("X-Rcpt: chef@test.local"));
    assert!(last.contains("Rapport - Sauvegarde-Atelier.html"), "pièce jointe HTML");
    assert!(last.contains(&format!("{}.zip", sum.id)), "pièce jointe ZIP");
    assert!(last.contains("Copie_fid") || last.contains("Copie fid") || last.contains("=E2=9C=93"), "objet");

    // Seulement en cas d'erreur : pas d'envoi quand tout va bien.
    let n = mails().len();
    t.mail.when = When::OnError;
    let mut sum = run_task(&t, Progress::new(), &work.join("data"), &work.join("arch")).unwrap();
    assert_eq!(after_run(&mut sum).unwrap(), "Email : pas d'envoi, aucune erreur");
    assert_eq!(mails().len(), n);
    // Simulation : jamais d'envoi.
    t.mail.when = When::Always;
    t.dry_run = true;
    let mut sum = run_task(&t, Progress::new(), &work.join("data"), &work.join("arch")).unwrap();
    assert!(after_run(&mut sum).is_none());
    t.dry_run = false;
    // Hors domaine sans autorisation : bloqué, la copie reste valable.
    t.mail.to = "chef@gmail.com".into();
    let mut sum = run_task(&t, Progress::new(), &work.join("data"), &work.join("arch")).unwrap();
    let st2 = after_run(&mut sum).unwrap();
    assert!(st2.starts_with("Email NON envoyé") && st2.contains("hors des domaines"), "{st2}");
    assert_eq!(mails().len(), n);
    authorize_external(&mut t.mail, "#fgjh#").unwrap();
    let mut sum = run_task(&t, Progress::new(), &work.join("data"), &work.join("arch")).unwrap();
    assert!(after_run(&mut sum).unwrap().starts_with("Email envoyé"));
    // Stratégie : destinataires imposés.
    std::env::set_var("FIDELIS_TEST_POLICY", r#"{"MailRecipients":"dsi@test.local"}"#);
    let mut sum = run_task(&t, Progress::new(), &work.join("data"), &work.join("arch")).unwrap();
    assert_eq!(after_run(&mut sum).unwrap(), "Email envoyé à dsi@test.local");
    std::env::remove_var("FIDELIS_TEST_POLICY");

    delete_account("STARTTLS").unwrap();
    set_domains("#fgjh#", "").unwrap();
}
