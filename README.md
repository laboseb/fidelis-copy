<p align="center"><img src="docs/manuel/img/logo.png" width="96" alt="Fidelis Copy"></p>

<h1 align="center">Fidelis Copy</h1>

<p align="center"><b>La copie de fichiers qui prouve qu'elle est fidèle.</b><br>
Rapide, multi-thread, vérifiée fichier par fichier, pour Windows 10, 11 et Server.</p>

<p align="center"><a href="https://github.com/laboseb/fidelis-copy/releases/latest"><b>Télécharger l'installeur</b></a> · <a href="dist/Manuel-Fidelis-Copy.pdf">Manuel PDF (français)</a> · Licence GNU GPL v3</p>

![Fidelis Copy pendant une copie : barre verte de copie et barre orange de vérification en parallèle](docs/manuel/img/m_run.png)

Copie de fichiers **rapide, multi-thread et vérifiée** pour Windows 10, Windows 11 et Windows Server.
Chaque fichier copié est relu sur la destination (sans le cache Windows) et son empreinte
**SHA-256, SHA-512 ou BLAKE3** est comparée à celle de l'original. Journal complet, rapports
HTML/CSV, manifeste standard et archive `.zip` scellée.

© S.BAILLEUL - ver 1.8.2 - Dec. 2026

| Copie terminée et prouvée fidèle | Thème clair |
|---|---|
| ![Copie fidèle](docs/manuel/img/m_done.png) | ![Thème clair](docs/manuel/img/m_light.png) |
| **Arrêt d'urgence**, avec effacement possible de la copie partielle | **Planification** réglée depuis l'application |
| ![Arrêt d'urgence](docs/manuel/img/m_stop.png) | ![Planification](docs/manuel/img/m_sched.png) |
| **Nouveau en 1.1 : copie vers un NAS ou un cloud** (SFTP, WebDAV, FTPS, FTP) | **Connexions** : mot de passe dans le Gestionnaire d'identification Windows |
| ![Copie vers le NAS](docs/manuel/img/m_remote_done.png) | ![Connexion SFTP](docs/manuel/img/m_conn_trust.png) |

## Fonctions

- Copie parallèle (jusqu'à 48 threads), dimensionnée selon les cœurs du processeur et le type de disque (SSD, disque dur, réseau)
- Niveau d'utilisation du processeur : Discret, Équilibré, Maximal
- Chemins de plus de 260 caractères (`\\?\`, `\\?\UNC\`, manifeste `longPathAware`)
- Empreinte de la source calculée pendant la lecture (lecture unique), relecture de la destination sans cache
- Modes : Tout copier, Différentielle, Synchroniser (avec simulation), Déplacer (suppression seulement après vérification, confirmation « OUI JE VEUX DEPLACER »)
- Arrêt d'urgence : reprendre, arrêter en conservant, ou arrêter en effaçant ce que la copie a créé
- Simulation signalée par un bouton bleu clair ; durée de chaque tâche affichée et inscrite au rapport
- Infobulles sur les boutons et options
- Écriture atomique (nom temporaire, vérification, puis renommage), nouvelles tentatives sur fichiers verrouillés
- Copie des fichiers ouverts dans un autre programme depuis un cliché instantané Windows (VSS)
- Tâches nommées et enregistrées, planification réglée entièrement depuis Fidelis Copy (fréquence, heure, jours, activation, test, suppression) et exécutée par le Planificateur de tâches Windows, avec détection des écarts et rattrapage des exécutions manquées
- Historique avec recherche ET / OU, revérification ultérieure, archive scellée (`SCEAU.txt`)
- Interface bleu nuit / orange foncé, thème clair, aide intégrée
- **Destinations distantes** (1.1) : NAS Synology/QNAP en SFTP, Infomaniak kDrive et Nextcloud en WebDAV (HTTPS), FTPS, FTP (avec avertissement). Vérification par empreinte calculée par le serveur (SFTP) ou fichier retéléchargé, envoi sous nom provisoire puis renommage, Synchroniser avec suppression distante, arrêt d'urgence avec effacement. Mots de passe dans le Gestionnaire d'identification Windows ; clé SSH et certificat auto-signé mémorisés à la première connexion
- **Rapport par email** (1.3) : envoi du rapport HTML et de l'archive scellée après chaque exécution (toujours ou seulement en cas d'erreur), comptes Gmail, Infomaniak, Orange, Nordnet, Microsoft 365, Exchange / relais SMTP ; envoi limité aux domaines de l'entreprise, tout destinataire extérieur exige le mot de passe interne
- Recherche rapide dans la liste des sources
- **Place disponible** (1.4) : taille totale des sources, jauge d'espace libre, copie refusée avant toute écriture si elle ne tient pas (aussi en simulation et vers un NAS)
- **Clé USB** (1.4) : badge, proposition d'effacer toute la clé avant la copie (confirmation écrite « EFFACER F: »)
- **Durée réaliste en simulation** (1.5) : test de vitesse réel de la destination (disque dur, SSD, NVMe, clé USB, RAM disk, réseau, NAS) et des sources, durée estimée de la vraie copie
- **Liste des sources agrandie** (1.5) : au survol, jusqu'en bas de la carte Mode
- **Copie en archive** (1.6) : .zip, .7z, et .rar si WinRAR est installé ; compression maximale, mot de passe AES-256, découpage en morceaux ; archive relue et chaque fichier vérifié par empreinte
- **ⓘ Destination non vide** (1.6) : mention « Des informations sont présentes dans la destination », aussi sur un NAS ou un cloud
- **Fidelis sur clé USB** (1.6) : copie vérifiée de l'application sur une clé, mode portable (réglages sur la clé)
- **Mises à jour** (1.6) : nouvelle version signalée et installée en un clic, installeur contrôlé par SHA-256 ; désactivable par GPO
- **Plusieurs destinations** (1.7) : jusqu'à 5 destinations par tâche (dossier, USB, réseau, NAS, cloud), en parallèle sur des supports différents, chacune vérifiée avec son rapport
- **File d'attente** (1.7) : copies enchaînées une par une ou en parallèle (jamais deux sur le même disque), puis veille ou extinction du PC
- **Listes d'exclusion** (1.7) : listes fournies et personnelles, cochées par tâche
- **Fenêtre adaptative** (1.7) : boutons toujours visibles jusqu'en 1024 × 600
- Intégration Explorateur : « Coller avec Fidelis Copy », « Envoyer vers »
- Ligne de commande `fidelisc.exe` (codes de retour pour scripts et supervision)
- Stratégies de groupe : modèles ADMX/ADML, installation silencieuse

## Structure

| Dossier | Contenu |
|---|---|
| `src/engine/` | Moteur : analyse, copie, empreintes, vérification, rapports |
| `src/gui/` | Application graphique (Slint) |
| `src/cli.rs`, `src/bin/` | Ligne de commande `fidelisc` |
| `src/remote/` | Destinations distantes : SFTP, WebDAV, FTP/FTPS, coffre des mots de passe, TLS |
| `src/mail.rs` | Envoi des rapports par email (SMTP, sécurité des destinataires) |
| `src/engine/pack.rs` | Copie en archive ZIP / 7z / RAR, relecture vérifiée |
| `src/portable.rs`, `src/update.rs` | Copie de l'application sur clé USB (mode portable), mises à jour depuis GitHub |
| `src/settings.rs` | Paramètres, tâches, historique, stratégies de groupe |
| `ui/` | Interface Slint et polices |
| `installer/` | Script Inno Setup 7.1 |
| `gpo/` | Modèles d'administration ADMX/ADML |
| `deploy/` | Script de déploiement silencieux par GPO |
| `docs/manuel/` | Source du manuel PDF |
| `tests-windows/` | Script de test sous Windows |

## Compiler sous Windows (scripts fournis)

- `Tout-Compiler.cmd` : enchaîne les trois étapes ci-dessous et ouvre `dist\`.
- `1-Compiler-EXE.cmd` : compile `fidelis.exe` et `fidelisc.exe` dans `dist\`, puis lance les tests ; tout l'affichage est gardé dans `compilation.log` (Rust requis : https://rustup.rs).
- `2-Compiler-Setup.cmd` : `dist\FidelisCopy-1.8.2-setup.exe` avec Inno Setup 7.1 (ISCC.exe trouvé automatiquement).
- `3-Generer-Manuel-PDF.cmd` : régénère le manuel PDF avec Microsoft Edge.

## Compiler (détail)

Avec Rust 1.80 ou plus récent :

```
cargo test --lib
cargo build --release
```

Depuis Linux, pour Windows : `rustup target add x86_64-pc-windows-gnu`, installer `mingw-w64`, puis
`cargo build --release --target x86_64-pc-windows-gnu`.

Copier `fidelis.exe`, `fidelisc.exe` et `Manuel-Fidelis-Copy.pdf` dans `dist/`, puis compiler
`installer/FidelisCopy.iss` avec Inno Setup 7.1 : l'installeur est produit dans `dist/`.

Le manuel PDF se génère avec Chrome :
`chrome --headless --print-to-pdf=dist/Manuel-Fidelis-Copy.pdf docs/manuel/manuel.html`.

## Licence

Copyright (C) 2026 S.BAILLEUL.

Fidelis Copy est un logiciel libre distribué sous licence **GNU GPL version 3** : voir `LICENSE`.
Les composants tiers gardent leurs propres licences : voir `THIRD-PARTY-NOTICES.txt`.
