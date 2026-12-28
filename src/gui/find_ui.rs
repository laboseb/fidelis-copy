//! Recherche dans l'historique : lignes de critères de la page « Historique & rapports ».
use super::*;
use slint::SharedString;
use fidelis_copy::find::{self, conditions, Criterion, Kind, COLUMNS};

const MAX_IN_LINE: usize = 3;
const MAX_LINES: usize = 4;

fn list(v: &[&str]) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(v.iter().map(|s| SharedString::from(*s)).collect::<Vec<_>>()))
}

fn row(c: &Criterion) -> CritRow {
    let k = &COLUMNS[c.column];
    CritRow {
        column: c.column as i32,
        condition: c.condition as i32,
        conditions: list(conditions(k.kind)),
        choices: list(k.choices),
        value: c.value.clone().into(),
        hint: k.hint.into(),
        bad: find::invalid(c),
    }
}

/// Reconstruit les lignes (après un ajout, un retrait ou un changement de colonne).
fn rebuild(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let lines: Vec<FindLine> = app.borrow().find.iter().map(|l| FindLine { crits: ModelRc::new(VecModel::from(l.iter().map(row).collect::<Vec<_>>())), full: l.len() >= MAX_IN_LINE }).collect();
    ui.set_find_full(lines.len() >= MAX_LINES);
    ui.set_find_lines(ModelRc::new(VecModel::from(lines)));
    apply(ui, app);
}

fn apply(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    ui.set_find_sentence(find::sentence(&app.borrow().find).into());
    show_history(ui, app);
}

/// Vide la recherche, sans rafraîchir la liste.
pub fn clear(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    app.borrow_mut().find.clear();
    ui.set_find_quick("".into());
    ui.set_find_sentence("".into());
    ui.set_find_full(false);
    ui.set_find_lines(ModelRc::default());
}

pub fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    ui.set_find_columns(list(&COLUMNS.iter().map(|c| c.name).collect::<Vec<_>>()));
    let on = |f: fn(&AppWindow, &Rc<RefCell<App>>)| {
        let (w, a) = (ui.as_weak(), app.clone());
        move || f(&w.unwrap(), &a)
    };
    ui.on_find_quick_changed(on(show_history));
    ui.on_find_clear(on(|ui, a| {
        clear(ui, a);
        show_history(ui, a);
    }));
    // line = -1 : nouvelle ligne (OU), sinon nouveau critère dans la ligne (ET).
    let (w, a) = (ui.as_weak(), app.clone());
    ui.on_find_add(move |line| {
        {
            let f = &mut a.borrow_mut().find;
            let n = f.len();
            match f.get_mut(line as usize) {
                Some(l) if l.len() < MAX_IN_LINE => l.push(Criterion::default()),
                None if n < MAX_LINES => f.push(vec![Criterion::default()]),
                _ => return,
            }
        }
        rebuild(&w.unwrap(), &a);
    });
    let (w, a) = (ui.as_weak(), app.clone());
    ui.on_find_remove(move |line, i| {
        {
            let f = &mut a.borrow_mut().find;
            let Some(l) = f.get_mut(line as usize).filter(|l| (i as usize) < l.len()) else { return };
            l.remove(i as usize);
            f.retain(|l| !l.is_empty());
        }
        rebuild(&w.unwrap(), &a);
    });
    let (w, a) = (ui.as_weak(), app.clone());
    ui.on_find_column(move |line, i, col| {
        if let Some(c) = a.borrow_mut().find.get_mut(line as usize).and_then(|l| l.get_mut(i as usize)) {
            let same = COLUMNS[c.column].kind == COLUMNS[col as usize].kind && COLUMNS[c.column].kind != Kind::Choice;
            c.column = col as usize;
            if !same {
                c.condition = 0;
                c.value.clear();
            }
        }
        rebuild(&w.unwrap(), &a);
    });
    let (w, a) = (ui.as_weak(), app.clone());
    ui.on_find_condition(move |line, i, cond| {
        if let Some(c) = a.borrow_mut().find.get_mut(line as usize).and_then(|l| l.get_mut(i as usize)) {
            c.condition = cond as usize;
        }
        rebuild(&w.unwrap(), &a);
    });
    let (w, a) = (ui.as_weak(), app.clone());
    ui.on_find_value(move |line, i, v| {
        let ui = w.unwrap();
        let r = {
            let mut app = a.borrow_mut();
            let Some(c) = app.find.get_mut(line as usize).and_then(|l| l.get_mut(i as usize)) else { return };
            c.value = v.to_string();
            row(c)
        };
        // La ligne n'est pas reconstruite : le champ garde le curseur pendant la saisie.
        if let Some(l) = ui.get_find_lines().row_data(line as usize) {
            l.crits.set_row_data(i as usize, r);
        }
        apply(&ui, &a);
    });
}
