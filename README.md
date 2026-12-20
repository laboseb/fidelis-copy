# Fidelis Copy

Copie de fichiers **rapide, multi-thread et vérifiée** pour Windows 10, Windows 11 et Windows Server.
Chaque fichier copié est relu sur la destination (sans le cache Windows) et son empreinte
**SHA-256, SHA-512 ou BLAKE3** est comparée à celle de l'original. Journal complet, rapports
HTML/CSV, manifeste standard et archive `.zip` scellée.

© S.BAILLEUL - ver 1.0.0 - Dec. 2026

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
- Tâches nommées et enregistrées, planification réglée entièrement depuis Fidelis Copy (fréquence, heure, jours, activation, test, suppression) et exécutée par le Planificateur de tâches Windows, avec détection des écarts et rattrapage des exécutions manquées
- Historique, revérification ultérieure, archive scellée (`SCEAU.txt`)
- Interface bleu nuit / orange foncé, thème clair, aide intégrée
- Intégration Explorateur : « Coller avec Fidelis Copy », « Envoyer vers »
- Ligne de commande `fidelisc.exe` (codes de retour pour scripts et supervision)
- Stratégies de groupe : modèles ADMX/ADML, installation silencieuse

## Structure

| Dossier | Contenu |
|---|---|
| `src/engine/` | Moteur : analyse, copie, empreintes, vérification, rapports |
| `src/gui/` | Application graphique (Slint) |
| `src/cli.rs`, `src/bin/` | Ligne de commande `fidelisc` |
| `src/settings.rs` | Paramètres, tâches, historique, stratégies de groupe |
| `ui/` | Interface Slint et polices |
| `installer/` | Script Inno Setup 7.1 |
| `gpo/` | Modèles d'administration ADMX/ADML |
| `deploy/` | Script de déploiement silencieux par GPO |
| `docs/manuel/` | Source du manuel PDF |
| `tests-windows/` | Script de test sous Windows |

## Compiler sous Windows (scripts fournis)

- `Tout-Compiler.cmd` : enchaîne les trois étapes ci-dessous et ouvre `dist\`.
- `1-Compiler-EXE.cmd` : tests puis `fidelis.exe` et `fidelisc.exe` dans `dist\` (Rust requis : https://rustup.rs).
- `2-Compiler-Setup.cmd` : `dist\FidelisCopy-1.0.0-setup.exe` avec Inno Setup 7.1 (ISCC.exe trouvé automatiquement).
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
