param([switch]$NewTatoeba)
# Run inside a separate working copy if you want to keep an existing set of weights.
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    $env:PYTHONUTF8 = '1'
    $python = Join-Path $root ".venv\Scripts\python.exe"
    function Invoke-XhimStep([string]$Program, [string[]]$Arguments) {
        & $Program @Arguments
        if ($LASTEXITCODE -ne 0) { throw "Failed: $Program $Arguments" }
    }
    function Invoke-XhimModule([string]$Module, [string[]]$Options = @()) {
        Invoke-XhimStep $python (@("-u", "-m", "training.$Module") + $Options)
    }

    # Check the native training tools before starting the long GPU run.
    Invoke-XhimStep "cargo" @("build","--locked","--profile","workbench","-p","xhim-tools")
    $fetch = @()
    if ($NewTatoeba) { $fetch += "--new-tatoeba" }
    Invoke-XhimModule "corpus.fetch" $fetch
    Invoke-XhimModule "corpus.prepare"
    Invoke-XhimModule "corpus.lexicon"
    Invoke-XhimModule "corpus.dictionaries"
    Invoke-XhimModule "corpus.contexts"
    Invoke-XhimStep $python @("tests/check_data.py")
    Invoke-XhimModule "corpus.language_data"
    Invoke-XhimStep "cargo" @("xhim","corpus")
    Invoke-XhimModule "corpus.spoken"
    Invoke-XhimModule "sentence.sequence_data"
    Invoke-XhimModule "recall.grams"
    Invoke-XhimModule "recall.keys"
    Invoke-XhimModule "recall.phonetic"
    Invoke-XhimModule "recall.words"
    Invoke-XhimModule "recall.ngram"
    Invoke-XhimModule "recall.homophones"
    Invoke-XhimModule "recall.adapt_terms"
    Invoke-XhimModule "recall.adapt_terms" @("--dictionary")
    # Mine ranking examples with exactly the weights deployed for inference.
    Invoke-XhimModule "deployment.export"
    Invoke-XhimModule "recall.rank"
    Invoke-XhimModule "sentence.competition"
    # Keep the segmentation corpus for mining distinct from the cased LM data.
    $tokens = "data/processed/character"
    $groups = "data/processed/competition.jsonl"
    $lm = "data/checkpoints/character"
    $features = "data/processed/fusion.jsonl"
    $fusion = "data/checkpoints/fusion.json"
    Invoke-XhimModule "sentence.sequence_data" @("--cased","--vocab-size","8192","--output",$tokens)
    Invoke-XhimModule "sentence.packed" @($tokens,"$lm.pt","--dim","512","--layers","6","--expansion","3","--sampling","balanced","--budget","300000000","--fast")
    Invoke-XhimModule "sentence.contrast" @("--candidates","8",
        "--pool-size","24","--groups",$groups,"--checkpoint","$lm.pt","--output","$lm-mmi.pt",
        "--batch","32","--microbatch","16","--steps","2500","--seed","165")
    Invoke-XhimModule "sentence.rescore" @("$lm-mmi.pt","$lm.safetensors")
    Invoke-XhimStep "cargo" @("xhim","fusion-features","$lm.safetensors",
        $groups,$features,"--width","24")
    Invoke-XhimModule "sentence.fusion" @($features,$fusion)
    Invoke-XhimModule "deployment.export" @("--sentence","$lm.safetensors",$fusion)
    Invoke-XhimStep "cargo" @("xhim","model-manifest")
    Invoke-XhimStep "cargo" @("xhim","check")
} finally { Pop-Location }
