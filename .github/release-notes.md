**Fidelis Copy 1.6.1** : la copie en archive fonctionne aussi vers un NAS ou un cloud.

- **Correctif 1.6.1** : archive vers un serveur (SFTP, WebDAV, FTPS, FTP), créée et vérifiée sur le PC puis envoyée, empreinte de chaque morceau contrôlée sur le serveur. Simulation et revérification comprises.

Rappel des nouveautés 1.6 :

- **Copie en archive** (.zip, .7z, et .rar si WinRAR est installé) : compression jusqu'au maximum, mot de passe AES-256 facultatif, découpage en morceaux (650 Mo, 4 Go, 25 Go). L'archive est relue et chaque fichier vérifié par empreinte. Photos et vidéos stockées telles quelles, sans recompression inutile.
- **ⓘ Des informations sont présentes dans la destination** : la destination contient déjà des fichiers ? Une mention l'indique, avec le détail au survol, aussi pour un NAS ou un cloud.
- **Copier Fidelis sur la clé USB** : l'application autonome est copiée et vérifiée sur la clé, puis fonctionne en mode portable sur n'importe quel PC.
- **Mises à jour** : Fidelis Copy signale les nouvelles versions publiées ici et les installe en un clic, après contrôle de l'empreinte SHA-256 de l'installeur. Désactivable dans les Paramètres ou par stratégie de groupe.

Fichiers joints : l'installeur (recommandé), l'application seule (`fidelis.exe`), la ligne de commande (`fidelisc.exe`) et le manuel PDF. L'installeur `FidelisCopy-1.6.1-setup.exe` est compilé automatiquement par GitHub Actions sous Windows. `SHA256SUMS.txt` donne l'empreinte de chaque fichier.
