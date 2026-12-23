**Fidelis Copy 1.4.2** : la copie vérifie la place disponible et reconnaît les clés USB.

- **Correctif 1.4.2** : dans les connexions, les réglages d'un type (SFTP, WebDAV, FTPS, FTP) ne se reportent plus sur les autres ; les autres types sont grisés dès qu'un champ est rempli.
- **Correctifs 1.4.1** : boutons centrés dans les bandeaux de titre ; l'adresse de l'email d'essai est mémorisée pour chaque compte.

- **Garde-fou d'espace** : avant toute écriture, en copie comme en simulation, Fidelis Copy calcule ce qui sera vraiment écrit et le compare à la place libre. Si cela ne tient pas, rien n'est écrit et une fenêtre indique ce qui manque. Fonctionne aussi vers un NAS (SFTP, WebDAV).
- **Taille des sources** affichée sous la liste, avec une jauge d'espace libre à côté de la destination.
- **Clé USB** : badge à côté de DESTINATION et proposition d'effacer toute la clé avant la copie, avec confirmation écrite « EFFACER F: ».
- **Interface** : bandeaux de titre jaune pâle, modes en pictogrammes, thème clair / sombre en un clic (soleil / lune), fenêtres refermables par ✕ ou Échap.
- Rappel 1.3 : envoi du rapport par email (Gmail, Infomaniak, Orange, Nordnet, Microsoft 365, Exchange), limité aux domaines de l'entreprise.

Fichiers joints : l'installeur (recommandé), l'application seule (`fidelis.exe`), la ligne de commande (`fidelisc.exe`) et le manuel PDF. L'installeur `FidelisCopy-1.4.2-setup.exe` est compilé automatiquement par GitHub Actions sous Windows. `SHA256SUMS.txt` donne l'empreinte de chaque fichier.
