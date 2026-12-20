![Fidelis Copy](https://raw.githubusercontent.com/laboseb/fidelis-copy/main/docs/manuel/img/m_remote_done.png)

**Fidelis Copy 1.1** : la copie vérifiée vers un NAS, un cloud ou un serveur.

- **Nouveau** : destinations SFTP (NAS Synology ou QNAP, serveur Linux), WebDAV sur HTTPS (Infomaniak kDrive, Nextcloud), FTPS et FTP.
- Connexions créées et testées dans Paramètres ; mots de passe rangés dans le Gestionnaire d'identification de Windows ; empreinte du serveur mémorisée à la première connexion.
- Chaque fichier envoyé est vérifié par empreinte, sous nom provisoire puis renommé. Tous les modes fonctionnent vers un serveur, y compris Synchroniser et l'arrêt d'urgence avec effacement.
- Manuel PDF : nouveau chapitre 8 avec un exemple pas à pas pour un NAS Synology.

Rappel des fonctions de la 1.0 : copie multi-thread, chemins de plus de 260 caractères, vérification SHA-256 / SHA-512 / BLAKE3 sans cache, journal et archive scellée, planification Windows, thèmes sombre et clair.

Fichiers joints : l'installeur (recommandé), l'application seule (`fidelis.exe`), la ligne de commande (`fidelisc.exe`) et le manuel PDF. L'installeur `FidelisCopy-1.1.0-setup.exe` est compilé automatiquement par GitHub Actions sous Windows. `SHA256SUMS.txt` donne l'empreinte de chaque fichier.

Licence GNU GPL v3. © 2026 S.BAILLEUL.
