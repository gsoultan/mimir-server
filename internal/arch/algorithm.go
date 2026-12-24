// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server, a server that trains, serves and manages mimir models,
// created and owned by Gembit Soultan Shirazi.
// It is free to use for personal and other noncommercial purposes, for
// nonprofits, and for companies with fewer than 100 people and under
// 1,000,000 USD in yearly revenue, under the PolyForm Noncommercial and
// PolyForm Small Business licenses. Any other use needs a commercial
// license from Gembit Soultan Shirazi. See the LICENSE and LICENSING.md files
// at the root of this repository.

package arch

// algorithms name the method each built-in model type learns with, in
// the words a data scientist would use, for people who want to know
// what runs underneath.
var algorithms = map[string]string{
	"mnist-mlp":         "Multilayer perceptron (a fully connected neural network) trained by gradient descent",
	"mnist-cnn":         "Convolutional neural network trained by gradient descent",
	"table-mlp":         "Multilayer perceptron over standardized columns and one-hot categories, trained by gradient descent",
	"text-mlp":          "Multilayer perceptron over hashed bag-of-words counts and the other columns, trained by gradient descent",
	"number-mlp":        "Multilayer perceptron regression, trained by gradient descent on squared error",
	"photo-cnn":         "Convolutional neural network trained by gradient descent",
	"photo-table":       "Convolutional neural network for the photo, joined with a multilayer perceptron for the columns",
	"table-auto":        "Automatic model selection: boosted trees, random forest, logistic regression, SVM, k-nearest neighbours and naive Bayes, each with several settings, scored on held-out rows, and the best three blended by greedy ensemble selection over their out-of-fold answers when that scores better",
	"number-auto":       "Automatic model selection: boosted trees, random forest, linear regression, SVM and k-nearest neighbours, each with several settings, scored on held-out rows, and the best three blended by greedy ensemble selection over their out-of-fold answers when that scores better",
	"table-boost":       "Gradient-boosted decision trees (as in XGBoost or LightGBM), with native categorical splits and early stopping on held-out rows",
	"number-boost":      "Gradient-boosted regression trees (as in XGBoost or LightGBM), with native categorical splits and early stopping on held-out rows",
	"number-counts":     "Gradient-boosted trees on a log link: Poisson loss for whole-number counts, Tweedie loss (power 1.5) for amounts, with native categorical splits",
	"table-either":      "Gradient-boosted decision trees and a multilayer perceptron, each taught on the same rows; the lower log loss on the held-out rows is kept",
	"number-either":     "Gradient-boosted trees on a log link (Poisson or Tweedie loss) and a multilayer perceptron on squared error, each taught on the same rows; the lower squared error on the held-out rows is kept",
	"table-xgboost":     "Gradient-boosted decision trees with XGBoost's default hist settings (eta 0.3, max_depth 6, lambda 1, min_child_weight 1, 255 bins, learned missing-value directions), with native categorical splits and early stopping on held-out rows",
	"number-xgboost":    "Gradient-boosted regression trees with XGBoost's default hist settings (eta 0.3, max_depth 6, lambda 1, min_child_weight 1, 255 bins, learned missing-value directions), with native categorical splits and early stopping on held-out rows",
	"table-forest":      "Random forest: bagged decision trees with random feature subsets and native categorical splits",
	"number-forest":     "Random forest regression: bagged decision trees with random feature subsets and native categorical splits",
	"table-linear":      "Logistic regression",
	"number-linear":     "Linear regression with a small L2 (ridge) penalty",
	"table-svm":         "Support vector machine with an RBF kernel",
	"number-svm":        "Support vector regression with an RBF kernel",
	"table-knn":         "k-nearest neighbours (k = 7), weighted by distance",
	"number-knn":        "k-nearest neighbours regression (k = 7), weighted by distance",
	"table-bayes":       "Naive Bayes",
	"few-answers":       "Semi-supervised self-training: gradient-boosted trees label the unanswered rows they are at least 90% sure of, balanced across answers, and learn again, for up to five rounds, with the number of rounds picked on held-out answered rows",
	"rating-scale":      "Ordinal regression: gradient-boosted regression trees on the step's rank, with an ordered-logit link whose scale is fit to held-out residuals",
	"find-groups":       "k-means clustering and, on small tables, Ward's hierarchical clustering, with the number of groups and the method picked by silhouette score",
	"odd-one":           "Isolation forest (anomaly detection)",
	"odd-one-local":     "Local outlier factor over the 20 nearest standardized rows (anomaly detection)",
	"recommend":         "Matrix factorization for implicit feedback (collaborative filtering)",
	"recommend-nearby":  "Neighbourhood collaborative filtering: purchases of same-category customers within a haversine (great-circle) distance",
	"best-action":       "Contextual bandit by the direct method: gradient-boosted trees learn the outcome of each situation and action",
	"plan-ahead":        "Offline reinforcement learning by fitted Q-iteration with gradient-boosted trees, discounted by 0.9 a step, keeping to actions the log took often in similar situations (as batch-constrained Q-learning does), scored on held-out journeys by weighted doubly robust off-policy evaluation over fitted Q evaluation",
	"who-to-target":     "Uplift modelling by a T-learner: one gradient-boosted tree model of the outcome with the action and one without, their difference the uplift, scored by a propensity-weighted AUC on the transformed outcome",
	"time-to-event":     "Discrete-time survival analysis with gradient-boosted trees, counting censored rows",
	"unusual-days":      "Time series anomaly detection: a robust baseline per series (the median of nearby steps plus the median seasonal offset), scored by the distance from it in units of the median absolute deviation",
	"forecast":          "Gradient-boosted trees over lagged values and calendar features (direct multi-step forecasting), or Holt-Winters exponential smoothing for a series it forecasts better or that is too short for the trees, or Croston's method (SBA or TSB) for a series with demand at few steps",
	"look-alike":        "Weighted k-nearest-neighbour similarity to the positive rows, with features weighted by how much they set them apart",
	"multi-label":       "One gradient-boosted tree classifier per label (binary relevance)",
	"discount-response": "Gradient-boosted tree classifier of the outcome given the situation and discount, swept over discount levels and kept non-decreasing",
	"pull-details":      "Information extraction: candidate spans from the character shapes of the values seen, scored by a softmax over each text's spans and none, on clues of the words and signs around them (AdaGrad, L2)",
	"text-topics":       "Topic modelling: non-negative matrix factorization (multiplicative updates) of TF-IDF over a stop-word-filtered vocabulary, 2 to 10 topics picked for coverage and distinct top words, served by a ridge regression from hashed bag-of-words to topic shares",
	"map-rows":          "Dimensionality reduction: principal component analysis to two components on standardized, one-hot encoded columns, with each component's sign set so its largest loading is positive",
	"put-in-order":      "Learning to rank: gradient-boosted regression on each row's relevance standardized within its list (a pointwise ranker with per-query normalization), scored by NDCG@10 on held-out lists",
	"several-numbers":   "Multi-output regression: one gradient-boosted regression tree ensemble per answered column, each with early stopping on held-out rows",
	"number-range":      "Gradient-boosted quantile regression (pinball loss at 0.1 and 0.9) for the range and squared error for the likeliest value, calibrated by conformalized quantile regression",
	"goes-together":     "Association rules by Apriori: items that appear in the same orders, ranked by lift over the item's own share of orders",
	"find-duplicates":   "TF-IDF cosine similarity over the words of names and other details, ignoring case, word order and legal forms",
	"find-things":       "CenterNet object detection on a ResNet backbone, trained by gradient descent",
	"outline-things":    "Semantic segmentation: a U-Net (encoder-decoder with skip connections) trained by Adam on cross-entropy plus Dice loss, with left-right flips",
	"photo-resnet":      "ResNet-18 convolutional neural network, trained by gradient descent, optionally fine-tuned from another ResNet",
	"photo-mobilenet":   "MobileNet convolutional neural network (depthwise separable convolutions), trained by gradient descent",
	"sound":             "Convolutional neural network over a mel spectrogram of each second of sound",
	"language-model":    "Transformer language model, writing one token at a time",
	"speech-to-text":    "Whisper encoder-decoder transformer over a log-mel spectrogram, decoding greedily in 30-second windows",
	"photo-search":      "CLIP contrastive image and text encoders (a vision transformer and a text transformer), ranked by cosine similarity",
	"text-embedding":    "Transformer text encoder (BERT, XLM-RoBERTa or Nomic BERT) trained for retrieval, pooled into one unit-length vector per text and compared by cosine similarity",
	"reranker":          "Transformer cross-encoder (BERT or XLM-RoBERTa) reading the question and a passage together, scored by a classification head",
	"mim":               "The model in the file, as it was built",
}

// Algorithm names the method a model type learns with, or "" when it is
// someone's own.
func (a Architecture) Algorithm() string { return algorithms[a.Name] }
