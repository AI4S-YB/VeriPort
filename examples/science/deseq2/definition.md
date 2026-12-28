# Standard error of the contrast

Counts of each group follow a negative binomial distribution with mean μ and
dispersion α. With a log link and n replicates, the variance of the estimated
natural-log mean of one group is (1/μ + α)/n. The two groups are independent, so
the variance of their difference is the sum of the two variances. Dividing the
standard error by ln(2) expresses it on the log2 scale.

A row without any counts carries no information about another gene. Removing it
does not change that gene's standard error.
