//! Three made-up game modes play an input file. What they do must be the expected output, byte for byte, on every
//! system. The outputs were read through by hand.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

#[allow(dead_code)]
#[path = "../examples/play.rs"]
mod example;

fn replay(program: &str, input: &str, expected: &str) {
    let [input, expected] = [input, expected].map(|text| text.replace("\r\n", "\n"));
    let output = example::play(program, &input);
    let differs = output
        .lines()
        .zip(expected.lines())
        .position(|(a, b)| a != b);
    assert!(
        output == expected,
        "line {:?} differs, all of it:\n{output}",
        differs.map(|n| n + 1)
    );
}

#[test]
fn king_of_the_hill() {
    replay(
        include_str!("../examples/king_of_the_hill.json"),
        include_str!("data/king_of_the_hill.input.tsv"),
        include_str!("data/king_of_the_hill.output.txt"),
    );
}

#[test]
fn infection() {
    replay(
        include_str!("../examples/infection.json"),
        include_str!("data/infection.input.tsv"),
        include_str!("data/infection.output.txt"),
    );
}

#[test]
fn gun_game() {
    replay(
        include_str!("../examples/gun_game.json"),
        include_str!("data/gun_game.input.tsv"),
        include_str!("data/gun_game.output.txt"),
    );
}
