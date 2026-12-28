**Fidelis Copy 1.9.0** : recherche dans l'Historique et droits NTFS fidèles.

- **Recherche dans l'Historique** : un champ cherche dans toutes les colonnes pendant la saisie. Des critères par colonne se combinent avec ET et OU, sans formule à écrire.
- **Correctif des droits NTFS** : avec « Copier les droits NTFS », un fichier restreint garde sa restriction et les droits des dossiers sont copiés. Si vous avez utilisé cette option avec une version précédente, relancez la tâche : les droits de la copie sont corrigés, même pour les fichiers identiques.
- **Correctif** : la page Historique défile sur les écrans peu hauts.

Rappel des nouveautés 1.8 :

- **Fichiers ouverts** : un fichier verrouillé (Outlook, base de données…) est copié depuis un cliché instantané Windows du disque, puis vérifié par empreinte. L'heure du cliché figure dans le journal et le rapport.
- **Droits administrateur** demandés une seule fois par copie, et seulement si un fichier verrouillé est rencontré.
- **Correctifs** : avec plusieurs destinations, un journal pouvait en remplacer un autre dans l'Historique ; en ligne de commande, une destination `distant://` était traitée comme un dossier local.
- Disques locaux NTFS uniquement. Une stratégie de groupe permet d'imposer ou d'interdire la fonction.

Rappel des nouveautés 1.7 :

- **Plusieurs destinations** : une même tâche copie vers jusqu'à 5 destinations (dossier, clé USB, réseau, NAS ou cloud), en parallèle quand les supports sont différents. Chaque destination est vérifiée par empreinte et a son propre rapport.
- **File d'attente** : ajoutez des copies avec « + File », même pendant qu'une copie tourne. Une par une ou en parallèle (jamais deux copies sur le même disque), puis ne rien faire, mettre en veille ou éteindre le PC.
- **Listes d'exclusion** : listes fournies (Système Windows, Temporaires, Développement, Médias lourds) et listes personnelles, cochées par tâche.
- **Fenêtre adaptative** : boutons toujours visibles, même sur un écran de 1024 × 600 ; menu réduit aux icônes sur les écrans étroits.

Fichiers joints : l'installeur (recommandé), l'application seule (`fidelis.exe`), la ligne de commande (`fidelisc.exe`) et le manuel PDF. L'installeur `FidelisCopy-1.9.0-setup.exe` est compilé automatiquement par GitHub Actions sous Windows. `SHA256SUMS.txt` donne l'empreinte de chaque fichier.
