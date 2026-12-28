# Reproduce a historical numeric-contrast SE bug. Only the package version changes.
args <- commandArgs(trailingOnly = TRUE)
stopifnot(length(args) == 3L, args[1] %in% c("1.48.1", "1.52.0"))
if (args[1] == "1.48.1") {
    old <- Sys.getenv("DESEQ2_OLD_LIB")
    stopifnot(dir.exists(old))
    .libPaths(c(old, .libPaths()))
}
suppressPackageStartupMessages(library(DESeq2))
stopifnot(as.character(packageVersion("DESeq2")) == args[1])
fixture <- read.table(file.path(args[2], "fixture.tsv"), header = TRUE, row.names = 1)
run <- function(rows) {
    counts <- as.matrix(rows[, 1:6])
    w <- as.matrix(rows[, 7:12])
    dimnames(w) <- dimnames(counts)
    meta <- data.frame(group = factor(rep(c("A", "B"), each = 3)), row.names = colnames(counts))
    dds <- DESeqDataSetFromMatrix(counts, meta, design = ~ 0 + group)
    sizeFactors(dds) <- rep(1, 6)
    dispersions(dds) <- rep(0.1, nrow(dds))
    assays(dds)[["weights"]] <- w
    fit <- nbinomWaldTest(dds, betaPrior = FALSE, quiet = TRUE)
    stopifnot(identical(resultsNames(fit), c("groupA", "groupB")))
    res <- results(fit, contrast = c(-1, 1), independentFiltering = FALSE, cooksCutoff = FALSE)
    as.data.frame(res)["target", c("log2FoldChange", "lfcSE", "pvalue")]
}
out <- rbind(run(fixture), run(fixture[rownames(fixture) != "zero", ]))
rownames(out) <- c("with_zero", "without_zero")
print(packageVersion("DESeq2"))
print(out, digits = 10)
write.table(out["lfcSE"], file.path(args[3], "se.txt"), col.names = FALSE, quote = FALSE)
write.table(out, file.path(args[3], "details.tsv"), sep = "\t", col.names = NA, quote = FALSE)
