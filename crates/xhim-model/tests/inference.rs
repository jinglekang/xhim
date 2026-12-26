use safetensors::tensor::{Dtype, TensorView, serialize};
use std::collections::HashMap;
use xhim_model::{Model, Scorer};

// One hidden unit and five words keep the expected scores hand-checkable.
fn weights(scale: f32) -> Vec<u8> {
    weights_with_scales(scale, scale, scale)
}

fn weights_with_scales(scale: f32, reverse_scale: f32, cloze_scale: f32) -> Vec<u8> {
    let meta = HashMap::from([
        ("format".into(), "xhim-neural-5gram-v5".into()),
        ("homophones".into(), r#"["tsui同事","tsui同时"]"#.into()),
        ("readings".into(), r#"["ci词","ku库"]"#.into()),
        ("quantization".into(), "symmetric-int8-per-row".into()),
        (
            "vocab".into(),
            r#"["<s>","<unk>","<en>","<num>","ai"]"#.into(),
        ),
        ("logz".into(), "10".into()),
    ]);
    let scales = scale.to_le_bytes().repeat(20);
    let reverse_scales = reverse_scale.to_le_bytes().repeat(25);
    let cloze_scales = cloze_scale.to_le_bytes().repeat(5);
    let bias = 0.5f32.to_le_bytes().repeat(5);
    // The closest token contributes only for AI. The last five rows
    // predict tokens, with a negative weight for the unknown Chinese ID.
    let mut reverse = [0u8; 25];
    reverse[19] = 2;
    reverse[21] = 254;
    let zero = 0f32.to_le_bytes();
    let one = 1f32.to_le_bytes();
    let tensors = [
        (
            "cloze.embedding.weight",
            TensorView::new(Dtype::I8, vec![5, 1], &[0, 0, 0, 0, 1]).unwrap(),
        ),
        (
            "cloze.embedding.scale",
            TensorView::new(Dtype::F32, vec![5], &scales[..20]).unwrap(),
        ),
        (
            "cloze.input.weight",
            TensorView::new(Dtype::I8, vec![1, 8], &[0, 0, 0, 1, 2, 0, 0, 0]).unwrap(),
        ),
        (
            "cloze.input.scale",
            TensorView::new(Dtype::F32, vec![1], &one).unwrap(),
        ),
        (
            "cloze.input.bias",
            TensorView::new(Dtype::F32, vec![1], &zero).unwrap(),
        ),
        (
            "cloze.hidden.weight",
            TensorView::new(Dtype::I8, vec![1, 1], &[1]).unwrap(),
        ),
        (
            "cloze.hidden.scale",
            TensorView::new(Dtype::F32, vec![1], &one).unwrap(),
        ),
        (
            "cloze.hidden.bias",
            TensorView::new(Dtype::F32, vec![1], &zero).unwrap(),
        ),
        (
            "cloze.output.weight",
            TensorView::new(Dtype::I8, vec![5, 1], &[0, 0, 0, 0, 1]).unwrap(),
        ),
        (
            "cloze.output.scale",
            TensorView::new(Dtype::F32, vec![5], &cloze_scales).unwrap(),
        ),
        (
            "cloze.output.bias",
            TensorView::new(Dtype::F32, vec![5], &bias).unwrap(),
        ),
        (
            "reverse.weight",
            TensorView::new(Dtype::I8, vec![25, 1], &reverse).unwrap(),
        ),
        (
            "reverse.scale",
            TensorView::new(Dtype::F32, vec![25], &reverse_scales).unwrap(),
        ),
        (
            "reverse.bias",
            TensorView::new(Dtype::F32, vec![5], &bias).unwrap(),
        ),
        (
            "homophone.weight",
            TensorView::new(Dtype::I8, vec![2, 1], &[2, 254]).unwrap(),
        ),
        (
            "homophone.scale",
            TensorView::new(Dtype::F32, vec![2], &scales[..8]).unwrap(),
        ),
        (
            "word.weight",
            TensorView::new(Dtype::I8, vec![8, 1], &[2, 0, 0, 254, 3, 0, 0, 6]).unwrap(),
        ),
        (
            "word.scale",
            TensorView::new(Dtype::F32, vec![8], &scales[..32]).unwrap(),
        ),
        (
            "context.weight",
            TensorView::new(Dtype::I8, vec![20, 1], &[1; 20]).unwrap(),
        ),
        (
            "context.scale",
            TensorView::new(Dtype::F32, vec![20], &scales).unwrap(),
        ),
        (
            "output.weight",
            TensorView::new(Dtype::I8, vec![5, 1], &[254; 5]).unwrap(),
        ),
        (
            "output.scale",
            TensorView::new(Dtype::F32, vec![5], &scales[..20]).unwrap(),
        ),
        (
            "output.bias",
            TensorView::new(Dtype::F32, vec![5], &bias).unwrap(),
        ),
    ];
    serialize(tensors, Some(meta)).unwrap()
}

#[test]
fn contextual_logits_are_limited_to_same_key_words_after_chinese_text() {
    let model = Model::read(&weights(0.5)).unwrap();
    assert_eq!(
        model.homophone_scores("tsui", "中", "文"),
        [("同事", 2.0), ("同时", -2.0)]
    );
    for (keys, context) in [
        ("tsui", ""),
        ("tsui", "上句。"),
        ("tsui", "AI"),
        ("ciku", "中文"),
    ] {
        assert!(model.homophone_scores(keys, context, "").is_empty());
    }
}

#[test]
fn reverse_model_reads_english_as_one_token_to_the_right_of_chinese() {
    let model = Model::read(&weights(0.5)).unwrap();
    assert_eq!(model.reverse_score(""), 0.);
    assert_eq!(model.reverse_score("AI中"), -4.);
    assert_eq!(model.reverse_score("中AI"), -5.);
    assert_eq!(model.reverse_score("中 AI"), -5.);
    assert_eq!(model.reverse_score("中ai文"), -9.5);
}

#[test]
fn scores_only_aligned_readings_using_signed_quantized_products() {
    let model = Model::read(&weights(0.5)).unwrap();
    assert_eq!(model.word_score("ciku", "词库"), Some(-1.0));
    assert_eq!(model.word_score("cikuci", "词库词"), Some(-1.5));
    assert_eq!(model.word_score("cikuciku", "词库词库"), Some(-4.5));
    for (keys, text) in [
        ("ci", "词"),
        ("ciku", "库词"),
        ("cik", "词库"),
        ("ciku", "词"),
        ("ciku", "词库词"),
    ] {
        assert_eq!(model.word_score(keys, text), None);
    }
}

#[test]
fn scores_signed_weights_and_advances_four_token_context() {
    let model = Model::read(&weights(0.5)).unwrap();
    let state = model.start("我 GPT4 42");
    assert_eq!(state, [0, 1, 2, 3]);
    let mut scorer = Scorer::default();
    // Four activations of 0.5, signed weight -2 * 0.5, and bias 0.5.
    let expected = ([1, 2, 3, 4], 11.5);
    assert_eq!(scorer.advance(&model, state, "AI"), expected);
    assert_eq!(scorer.advance(&model, state, "ai"), expected);
    assert_eq!(scorer.advance(&model, state, "Rust"), ([1, 2, 3, 2], 14.5));
    assert_eq!(scorer.advance(&model, state, "你好"), ([2, 3, 1, 1], 33.0));
}

#[test]
fn rejects_truncation_and_invalid_row_scales() {
    let mut data = weights(0.5);
    data.pop();
    assert!(Model::read(&data).is_err());
    for scale in [0., -1., f32::NAN, f32::INFINITY, 2.] {
        assert!(Model::read(&weights(scale)).is_err());
        assert!(Model::read(&weights_with_scales(0.5, scale, 0.5)).is_err());
        assert!(Model::read(&weights_with_scales(0.5, 0.5, scale)).is_err());
    }
}

#[test]
fn character_review_rejects_non_han_unknown_or_multiple_differences() {
    let model = Model::read(&weights(0.5)).unwrap();
    for (first, other) in [
        ("AI", "Ai"),
        ("同事", "同时"),
        ("甲", "甲"),
        ("甲", "甲乙"),
        ("甲乙", "丙丁"),
        ("Ａ", "甲"),
    ] {
        assert_eq!(model.substitution_scorer("", first)(other), None);
    }
}
